// ===== File: modules/tentanas/targets.js - the block targets of the Sharing tab (n12): the targets table, the target detail with the initiator allowlist and the configfs preview, pause / resume and delete =====
//
// One list request feeds the section: the targets of this node plus what this
// node can actually serve (LIO, nvmet, iSER, NVMe-oF over RDMA,
// DH-HMAC-CHAP), the interfaces the portal picker offers and the zvols that
// are still free.
//
// Everything in here repeats one fact, because it is the fact the plan asks to
// be repeated (§5.5): an IQN/NQN is declared by the CLIENT, so the allowlist
// is a filter and not a login, and a block export hands out a raw disk with no
// file ACLs.

import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { T, sprite, ADMIN_TIMEOUT_MS, fmtBytes, fmtAgo, fmtDate, fmtDuration, parseServerTs, errMessage, errCode, wordReasons, nodeTextTitle } from '/js/modules/tentanas/format.js';
import { setAttr, setText, patchHtml, patchKeyedList, SLOT, slotEl, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { openRetypeDialog } from '/js/lib/retype-dialog.js';
import { followResponse, warningHtml, NAS_DIALOG, nasRetypeLabel } from '/js/modules/tentanas/dialogs.js';
import { openTargetWizard, sharedHostWarning, parseHostNqns, invalidHostNqns, kernelSupportText } from '/js/modules/tentanas/target-wizard.js';
import '/js/components/tf-table.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-button.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-window.js';
import '/js/components/tf-input.js';
import '/js/components/tf-checkbox.js';
import { portalDrifted, bindableAddresses } from '/js/modules/tentanas/target-wizard.js';
import { primaryAddress } from '/js/modules/tentanas/target-wizard.js';

export const protocolLabel = (protocol) => (protocol === 'nvmet' ? 'NVMe-oF' : 'iSCSI');
export const protocolChipHtml = (protocol) => `<tf-chip size="sm" status="${protocol === 'nvmet' ? 'accent' : 'info'}" label="${escapeAttr(protocolLabel(protocol))}"></tf-chip>`;

const AUTH_LABEL = {
  none: 'targets.auth_none',
  chap: 'targets.auth_chap',
  'mutual-chap': 'targets.auth_mutual_chap',
  dhchap: 'targets.auth_dhchap',
  'dhchap-bidi': 'targets.auth_dhchap_bidi',
};
export const authLabel = (method) => T(AUTH_LABEL[method] || 'targets.auth_none');

/**
 * The "Uwierzytelnienie" cell of n12. `none` is the only one that is not a
 * green lock: an unauthenticated target is reachable by whoever gets to the
 * portal, whatever the allowlist says.
 */
export function authChipHtml(auth) {
  const method = auth?.method || 'none';
  if (method === 'none') {
    return `<tf-chip size="sm" status="warn" icon="alert" label="${escapeAttr(T('targets.auth_none_warning'))}"></tf-chip>`;
  }
  return `<tf-chip size="sm" status="ok" icon="lock" label="${escapeAttr(authLabel(method))}"></tf-chip>`;
}

const TRANSPORT_LABEL = { tcp: 'targets.transport_tcp', iser: 'targets.transport_iser', rdma: 'targets.transport_rdma' };
export const transportLabel = (transport) => T(TRANSPORT_LABEL[transport] || 'targets.transport_tcp');

/**
 * The "Portal / transport" cell: the address the kernel actually binds, and
 * underneath it the interface the admin picked - or the fact that no interface
 * was picked at all, which is the case the wizard makes you confirm.
 *
 * n12 prints only ONE of the two on its second line (the iSCSI row shows
 * "iface storage0", the NVMe-oF row "TCP + RDMA (RoCE)"); this prints both.
 * Deliberate: the interface is the half the portal-drift alert is about, and a
 * row that shows an address without saying which interface it was picked on
 * gives an admin nothing to compare the alert against.
 */
export function portalCellHtml(target) {
  const portals = target.portals || [];
  if (!portals.length) return '-';
  const address = `${portals[0].address}:${portals[0].port}`;
  const iface = portals[0].interface
    ? T('targets.iface', { name: portals[0].interface })
    : T('targets.all_interfaces');
  const transports = [...new Set(portals.map((p) => transportLabel(p.transport)))].join(' + ');
  return `<span class="tf-table__cell--mono">${escapeHtml(address)}</span><div class="tf-table__cell-sub">${escapeHtml(iface)} · ${escapeHtml(transports)}</div>`;
}

export function sourceCellHtml(target) {
  const lun = (target.luns || [])[0];
  if (!lun) return '-';
  const size = [fmtBytes(lun.sizeBytes), lun.thin ? T('datasets.thin_short') : ''].filter(Boolean).join(' · ');
  return `<span class="tf-table__cell--mono">zvol ${escapeHtml(lun.source)}</span><div class="tf-table__cell-sub">${escapeHtml(size)}</div>`;
}

/**
 * The fleet table's "Źródło" of a target (n01): one line, "zvol fast/scratch ·
 * 500 GB", where the Sharing tab stacks the size under the source.
 */
export function fleetSourceHtml(target) {
  const lun = (target.luns || [])[0];
  if (!lun) return '-';
  const line = [`zvol ${lun.source}`, fmtBytes(lun.sizeBytes), lun.thin ? T('datasets.thin_short') : ''].filter(Boolean).join(' · ');
  return `<span class="tf-table__cell--mono"><span class="tf-table__cell-title">${escapeHtml(line)}</span></span>`;
}

/** The transports of a target's portals as n01 writes them: "TCP+RDMA" -
 *  the bare acronyms, where the detail's `transportLabel` adds "(RoCE)". */
export const transportsText = (target) => [...new Set((target.portals || []).map((p) => String(p.transport || 'tcp').toUpperCase()))].join('+');

/**
 * The fleet's "Sesje" cell of a target. The node counts NVMe-oF sessions for
 * the fleet at most every five minutes (`targets::FLEET_SESSIONS_MAX_AGE`),
 * while an iSCSI count is read live: the tooltip says how old an NVMe-oF
 * count may be, so two counts of different freshness do not look alike.
 */
export const FLEET_NVMET_SESSIONS_MAX_AGE_MIN = 5;
export function fleetSessionsHtml(target) {
  const label = escapeHtml(sessionsCountLabel(target));
  if (target.protocol !== 'nvmet' || target.sessionsKnown !== true) return label;
  return `<span title="${escapeAttr(T('fleet.sessions_nvmet_age', { minutes: FLEET_NVMET_SESSIONS_MAX_AGE_MIN }))}">${label}</span>`;
}

/**
 * The count next to "Zalogowane initiatory", and the sentence under it when
 * the list is empty.
 *
 * `sessionsKnown` is the whole reason these are functions: for NVMe-oF the
 * node may be unable to measure at all (nvmet publishes its controllers in
 * debugfs, not configfs), and a confident "0" would be a lie in exactly the
 * place - the delete dialog's blast radius - where it costs a client its disk
 * mid-write. Unknown reads as a dash with the reason, never as zero.
 */
// `!== true`, not `=== false`: the safe default is "unknown". The node's own
// field is `#[serde(default)]`, so a response built before this field existed -
// or one that lost it in transit - arrives with nothing there, and printing a
// confident "0" for it is exactly the measured zero the whole path exists to
// avoid. A dash asks the admin to look; a zero tells them not to.
export const sessionsCountLabel = (t) => (t.sessionsKnown !== true ? '-' : String((t.sessions ?? 0)));
export const sessionsEmptyText = (t) => T(t.sessionsKnown !== true ? 'targets.sessions_unknown' : 'targets.sessions_none');

// A target's state detail in the reader's language (wave 6, MAJOR 25): the
// node sends it as codes (`targets::target_state`, `NasTarget::state_reasons`)
// beside its own English sentence, which becomes the tooltip. A row stored
// before the codes - and an older node - has only the sentence, shown as it
// came until the node judges the row again.
const TARGET_STATE_WORDS = new Map([
  ['target_kernel_missing', (p) => (p.protocol ? T('targets.state_reason.kernel_missing', { proto: protocolLabel(p.protocol) }) : null)],
  ['target_volume_missing', () => T('targets.state_reason.volume_missing')],
  ['target_portal_moved', (p) => {
    // N19b: where the address was, what its interface holds now, where it
    // went, and whether anything listens there.
    if (!p.address || !p.interface || !['true', 'false'].includes(p.in_kernel)) return null;
    // Three states of the interface the portal was pinned to (wave-6
    // critic MAJOR 2): it holds other addresses, it is there with NONE (link
    // down, lease lost), or it is gone. A node before `interface_state` sent
    // `current` only when it had addresses to name.
    const state = p.interface_state || (p.current ? 'addressed' : 'missing');
    let head;
    if (state === 'addressed' && p.current) head = T('targets.state_reason.portal_moved_head', { address: p.address, interface: p.interface, current: p.current });
    else if (state === 'no_address') head = T('targets.state_reason.portal_moved_head_no_address', { address: p.address, interface: p.interface });
    else if (state === 'missing') head = T('targets.state_reason.portal_moved_head_gone', { address: p.address, interface: p.interface });
    else return null;
    // Since WHEN the address is elsewhere (critic wave 6, MINOR 11): the
    // node's drift alert was raised at the first tick that saw the move.
    const since = p.since && parseServerTs(p.since) ? fmtDate(p.since) : '';
    const sinceKey = since ? '_since' : '';
    if (!p.elsewhere) return `${head} ${T('targets.state_reason.portal_moved_nowhere')} ${T('targets.state_reason.portal_moved_tail')}`;
    // N19b's case - nothing listens there - ends as the mockup does: the
    // export "will not be moved there automatically".
    if (p.in_kernel !== 'true') return `${head} ${T('targets.state_reason.portal_moved_silent' + sinceKey, { elsewhere: p.elsewhere, since })}`;
    return `${head} ${T('targets.state_reason.portal_moved_reachable' + sinceKey, { elsewhere: p.elsewhere, since })} ${T('targets.state_reason.portal_moved_tail')}`;
  }],
  ['target_not_exported', () => T('targets.state_reason.not_exported')],
  // The tick found this active target's RDMA listener gone (critic RDMA r1,
  // MAJOR 2); `shared`: other targets use the same listener.
  ['target_listener_lost', (p) => {
    const word = transportWord(p.transport);
    if (!p.address || !/^\d+$/.test(String(p.port || '')) || !word || !['true', 'false'].includes(p.shared)) return null;
    return T(`targets.state_reason.listener_lost${p.shared === 'true' ? '_shared' : ''}`, { transport: word, portal: `${p.address}:${p.port}` });
  }],
  // The node's sharing was stopped with the disable (n18d, wave 10).
  ['sharing_suspended', () => T('targets.state_reason.sharing_suspended')],
  ['target_no_auth', () => T('targets.state_reason.no_auth')],
  ['import_secret_needed', () => T('targets.state_reason.import_secret_needed')],
  ['import_all_interfaces', () => T('targets.state_reason.import_all_interfaces')],
]);

export function targetStateText(t) {
  return wordReasons(t?.stateReasons, TARGET_STATE_WORDS) || String(t?.stateDetail || '');
}

// The node's own sentence, as the tooltip of the worded one.
export function targetStateTitle(t) {
  const own = String(t?.stateDetail || '');
  return own && targetStateText(t) !== own ? nodeTextTitle(own) : '';
}

/**
 * The one place a target's state becomes a chip.
 *
 * Shared by the table and the detail window, which used to render the same row
 * two different ways one click apart: an unauthenticated `active` target was a
 * yellow "warning" in the table and a green "active" in the window. `''` means
 * "nothing worth a chip" - a clean active row in the table draws none, and the
 * detail window, which always wants one, supplies the green one itself.
 */
function stateChip(t) {
  const shown = targetStateText(t);
  if (t.state === 'error') {
    return `<span title="${escapeAttr(shown)}"><tf-chip size="sm" status="err" dot label="${escapeAttr(T('targets.state_error'))}"></tf-chip></span>`;
  }
  if (!t.enabled || t.state === 'disabled') {
    return `<tf-chip size="sm" status="neutral" label="${escapeAttr(T('targets.state_disabled'))}"></tf-chip>`;
  }
  // Stopped with the node's sharing (n18d, wave 10): out of the kernel until
  // TentaNas is enabled again - not an error, and not active either.
  if (t.state === 'suspended') {
    return `<span title="${escapeAttr(shown)}"><tf-chip size="sm" status="warn" label="${escapeAttr(T('targets.state_suspended'))}"></tf-chip></span>`;
  }
  // The node has decided this target should be exported and is not exporting
  // it yet - saved seconds ago, a pool still importing, a reconcile that has
  // not come round. Nothing is wrong, so it is not an error; but it is not
  // ACTIVE either, and a green chip over an empty kernel is exactly how a
  // target lost to a transient used to sit "active" forever with nothing
  // behind it.
  if (t.state === 'pending') {
    return `<span title="${escapeAttr(shown)}"><tf-chip size="sm" status="info" dot label="${escapeAttr(T('targets.state_pending'))}"></tf-chip></span>`;
  }
  // An ACTIVE target with a detail is the node saying the export works and is
  // not authenticated - never silent, never the same chip as a clean one.
  if (shown) {
    return `<span title="${escapeAttr(shown)}"><tf-chip size="sm" status="warn" dot label="${escapeAttr(T('targets.state_warning'))}"></tf-chip></span>`;
  }
  return '';
}

export function targetRow(t) {
  return {
    _target: t,
    name: `<div class="tf-table__cell-row">${sprite('target')}<span class="tf-table__cell--mono"><span class="tf-table__cell-title tf-table__cell-title--strong">${escapeHtml(t.name)}</span></span>${stateChip(t)}</div>${targetStateText(t) ? `<div class="tf-table__cell-sub"${targetStateTitle(t) ? ` title="${escapeAttr(targetStateTitle(t))}"` : ''}>${escapeHtml(targetStateText(t))}</div>` : ''}`,
    protocol: protocolChipHtml(t.protocol),
    source: sourceCellHtml(t),
    auth: authChipHtml(t.auth),
    portal: portalCellHtml(t),
  };
}

// ---------------------------------------------------------------------------
// The section of the Sharing tab
// ---------------------------------------------------------------------------

/**
 * Draws the "Targety blokowe" card into `host` and returns a controller the
 * Sharing tab drives: `render(state)` repaints from the last list answer,
 * `reload()` asks for a fresh one.
 */
export function mountTargetsSection(screen, host, { onChange = null } = {}) {
  const sourceNodeId = screen.nodeId;
  const isCurrent = () => host.isConnected && !screen.disposed && screen.nodeId === sourceNodeId;
  host.innerHTML = `
    <div class="section-card">
      <div class="section-card-head">
        <div class="title">${sprite('target')} ${escapeHtml(T('targets.title'))} <tf-chip size="sm" status="neutral" id="nas-tg-count" label="0"></tf-chip></div>
        <span class="hint">${escapeHtml(T('targets.hint'))}</span>
      </div>
      <div id="nas-tg-list"></div>
      <div id="nas-tg-services"></div>
    </div>`;

  const state = { targets: [], capabilities: null, services: [], filter: 'all', query: '', error: '' };

  const guardAdmin = () => {
    if (screen.isAdmin) return true;
    toast(T('elevation.admin_only'), 'warning');
    return false;
  };
  const refresh = () => { if (onChange) onChange(); };
  const openCreate = () => {
    if (!guardAdmin()) return;
    openTargetWizard(screen, { capabilities: state.capabilities, targets: state.targets, onDone: refresh, isCurrent });
  };
  // The pencil opens the WIZARD, which is what n12 says it does. The detail
  // window is one row-click away and carries the things the wizard does not
  // (the iSCSI allowlist, the rendered configfs plan), so both surfaces are
  // reachable in one click instead of the wizard being two.
  const openEdit = (target) => {
    if (!guardAdmin()) return;
    openTargetWizard(screen, { target, capabilities: state.capabilities, targets: state.targets, onDone: refresh, isCurrent });
  };

  const visible = () => state.targets.filter((t) => {
    if (state.filter !== 'all' && t.protocol !== state.filter) return false;
    if (!state.query) return true;
    const q = state.query;
    return t.name.toLowerCase().includes(q)
      || (t.wwn || '').toLowerCase().includes(q)
      || (t.luns || []).some((l) => (l.source || '').toLowerCase().includes(q));
  });

  const paint = () => {
    // The kernel side of each protocol, when it is not there. A node that
    // cannot serve NVMe-oF says so here instead of only inside the wizard.
    patchHtml(host.querySelector('#nas-tg-services'), state.services
      .filter((s) => !s.installed)
      .map((s) => {
        const detail = kernelSupportText(s.reasons, s.detail);
        const title = detail !== String(s.detail || '') ? nodeTextTitle(s.detail) : '';
        return `<div class="muted"${title ? ` title="${escapeAttr(title)}"` : ''}>${escapeHtml(T('targets.service_missing', { proto: protocolLabel(s.protocol), detail }))}</div>`;
      })
      .join(''));
    const list = host.querySelector('#nas-tg-list');
    setAttr(host.querySelector('#nas-tg-count'), 'label', String(state.targets.length));
    if (state.error && !state.targets.length) {
      patchHtml(list, `<div class="num-err">${escapeHtml(state.error)}</div>`);
      return;
    }
    if (!state.targets.length) {
      if (patchHtml(list, `
        <tf-empty-state icon="target" title="${escapeAttr(T('targets.empty_title'))}" message="${escapeAttr(T('targets.empty_msg'))}">
          ${screen.isAdmin ? `<tf-button variant="secondary" icon="plus" data-act="create-empty">${escapeHtml(T('targets.create'))}</tf-button>` : ''}
        </tf-empty-state>`)) {
        list.querySelector('[data-act="create-empty"]')?.addEventListener('click', openCreate);
      }
      return;
    }
    // One host, one writer (see the file-share table): the shell is written and
    // wired exactly once, every later poll only hands over new rows.
    const shell = `
        <tf-table id="nas-tg-table" actions-label="${escapeAttr(I18n.t('common.actions'))}" empty-message="${escapeAttr(T('targets.none_match'))}">
          <tf-column key="name" label="${escapeAttr(T('targets.col_name'))}" renderer="html" fill></tf-column>
          <tf-column key="protocol" label="${escapeAttr(T('targets.col_protocol'))}" renderer="html" nowrap></tf-column>
          <tf-column key="source" label="${escapeAttr(T('targets.col_source'))}" renderer="html" hide-below="900"></tf-column>
          <tf-column key="auth" label="${escapeAttr(T('targets.col_auth'))}" renderer="html" nowrap></tf-column>
          <tf-column key="portal" label="${escapeAttr(T('targets.col_portal'))}" renderer="html" hide-below="1024"></tf-column>
        </tf-table>`;
    if (patchHtml(list, shell)) {
      const table = list.querySelector('#nas-tg-table');
      table.rowActions = (row, idx, currentRow) => {
        const live = () => currentRow?.() ?? row;
        const t = row._target;
        const wrap = document.createElement('div');
        wrap.className = 'tf-table__cell-row';
        wrap.innerHTML = screen.isAdmin ? `
          <tf-button size="sm" variant="ghost" icon="edit" data-act="edit" title="${escapeAttr(T('targets.edit'))}"></tf-button>
          <tf-button size="sm" variant="ghost" icon="${t.enabled ? 'pause' : 'play'}" data-act="pause" title="${escapeAttr(t.enabled ? T('targets.pause') : T('targets.resume'))}"></tf-button>
          <tf-button size="sm" variant="ghost" tone="critical" icon="trash" data-act="delete" title="${escapeAttr(T('targets.delete'))}"></tf-button>`
          : `<tf-button size="sm" variant="ghost" icon="eye" data-act="details" title="${escapeAttr(T('targets.details'))}"></tf-button>`;
        wrap.querySelector('[data-act="details"]')?.addEventListener('click', (e) => { e.stopPropagation(); screen.openTarget(live()._target.targetId); });
        wrap.querySelector('[data-act="edit"]')?.addEventListener('click', (e) => { e.stopPropagation(); openEdit(live()._target); });
        wrap.querySelector('[data-act="pause"]')?.addEventListener('click', (e) => { e.stopPropagation(); const cur = live()._target; setTargetEnabled(screen, cur, !cur.enabled, refresh, isCurrent); });
        wrap.querySelector('[data-act="delete"]')?.addEventListener('click', (e) => { e.stopPropagation(); openTargetDeleteDialog(screen, live()._target, refresh, isCurrent); });
        return wrap;
      };
      table.addEventListener('row-click', (e) => screen.openTarget(e.detail.row._target.targetId));
    }
    list.querySelector('#nas-tg-table').rows = visible().map(targetRow);
    // Nazwa z alertu zostaje rozwiązana do trwałego identyfikatora targetu.
    const wanted = screen.targetName;
    if (wanted) {
      screen.targetName = null;
      const row = state.targets.find((t) => t.name === wanted);
      if (row) {
        screen.openTarget(row.targetId);
      }
    }
  };

  return {
    state,
    openCreate,
    set(answer) {
      state.targets = (answer.targets || []).slice().sort((a, b) => a.name.localeCompare(b.name));
      state.capabilities = answer.capabilities || null;
      state.services = answer.services || [];
      state.error = '';
      paint();
    },
    fail(message) {
      state.error = message;
      paint();
    },
    filter(value) { state.filter = value; paint(); },
    search(value) { state.query = (value || '').trim().toLowerCase(); paint(); },
  };
}

/**
 * "Zatrzymaj target": the target keeps everything it has, only `enabled`
 * flips - and the node takes it back out of the kernel, because a paused
 * target that still exports a disk would be a lie.
 */
export async function setTargetEnabled(screen, target, enabled, onDone, isCurrent) {
  const title = enabled ? T('targets.resume_title', { name: target.name }) : T('targets.pause_title', { name: target.name });
  const res = await screen.withSudo((sudoPassword) => screen.nas('tentaNasTargetUpdateRequest', {
    targetId: target.targetId,
    // NO portals, and no `repickPortal`. Pausing a target is not a request to
    // move its portal, and sending one used to be exactly that: the node
    // re-derived the address from the interface on every save, so one click on
    // "Wznów" could rebind a drifted export onto a network nobody picked - and
    // on an interface with two addresses it moved a LIVE portal, cutting off
    // every initiator logged in on the old one (owner decision 2026-09-04).
    portals: [],
    auth: target.auth || null,
    initiators: target.initiators || [],
    portGroups: target.portGroups || [],
    // Already stored as such; re-confirming keeps a paused 0.0.0.0 target from
    // being refused on resume.
    confirmAllInterfaces: (target.portals || []).some((p) => !p.interface),
    enabled,
    sudoPassword,
  }, { timeoutMs: ADMIN_TIMEOUT_MS }), title, isCurrent);
  followResponse(screen, res, onDone, enabled ? T('targets.resumed_done', { name: target.name }) : T('targets.paused_done', { name: target.name }));
}

// ---------------------------------------------------------------------------
// Target detail: the allowlist, the port groups and the rendered configfs
// ---------------------------------------------------------------------------

const GROUP_STATE_LABEL = {
  optimized: 'targets.group_optimized',
  'non-optimized': 'targets.group_non_optimized',
  unavailable: 'targets.group_unavailable',
  transitioning: 'targets.group_transitioning',
};
/// A state this build does not know is shown AS IT IS. Falling back to
/// "Active/Optimized" would report the most optimistic possible reading of a
/// path whose real state we could not name.
export const groupStateLabel = (state) => (GROUP_STATE_LABEL[state] ? T(GROUP_STATE_LABEL[state]) : String(state || '-'));

/**
 * One line of "Zalogowane initiatory": both halves of a session, the way the
 * share detail shows them in its two columns.
 *
 * `client` is WHERE the session came from - an address - and `user` is the
 * identity it declared (an initiator IQN, a host NQN). For NVMe-oF they
 * differ, because nvmet publishes `host_traddr` next to `hostnqn`, and the
 * difference is the point §5.5 keeps making: the NQN is a string the client
 * picks for itself, the address is not. For iSCSI the two are the same string
 * and only one is printed.
 */
export const sessionLine = (s) => (s.client && s.user && s.user !== s.client
  ? `${escapeHtml(s.client)} · ${hostIdentityHtml(s.user)}`
  : hostIdentityHtml(s.client || s.user || '-'));

// A host NQN built from a UUID (`nqn.2014-08.org.nvmexpress:uuid:<uuid>`,
// what `nvme gen-hostnqn` writes) is one opaque string of 36 characters
// after its prefix. n19 shows it with the UUID cut in the middle
// ("…:uuid:9f2c…a17b"); the whole identity stays in the tooltip, because the
// admin compares it with the client's own `/etc/nvme/hostnqn`.
const UUID_HOST_NQN = /^(.*:uuid:)([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i;

/** An allowlisted or logged-in IQN/NQN as a cell shows it (see above). */
export function hostIdentityHtml(identity) {
  const text = String(identity || '');
  const m = UUID_HOST_NQN.exec(text);
  if (!m) return escapeHtml(text || '-');
  return `<span title="${escapeAttr(text)}">${escapeHtml(`${m[1]}${m[2].slice(0, 4)}…${m[2].slice(-4)}`)}</span>`;
}

/**
 * The allowlist's "Stan" cell (n19, MAJOR 27 front slice): whether this
 * IQN/NQN has a session right now, read from the session list the node
 * already returns - the identity each session logged in with.
 * Where the node could not measure sessions (`sessionsKnown` is not true:
 * NVMe-oF without the channel or debugfs) the cell is a dash with the reason
 * the sessions card gives, never a confident "niepołączony".
 */
export function hostConnectionHtml(t, sessions, identity) {
  if (t?.sessionsKnown !== true) {
    return `<span class="text-3" title="${escapeAttr(sessionsEmptyText(t))}">-</span>`;
  }
  const id = String(identity || '').toLowerCase();
  // `user` is the identity (NVMe-oF: `client` is the address); an iSCSI
  // session carries the IQN in both.
  const on = (sessions || []).some((s) => String(s.user || s.client || '').toLowerCase() === id);
  return on
    ? `<tf-chip size="sm" status="ok" dot label="${escapeAttr(T('targets.host_connected'))}"></tf-chip>`
    : `<tf-chip size="sm" status="neutral" label="${escapeAttr(T('targets.host_not_connected'))}"></tf-chip>`;
}

/**
 * The allowlist's "Ostatnie połączenie" cell (n19, MAJOR 27): "teraz" while
 * the initiator has a session, otherwise the last time the node's sampler saw
 * one (`initiatorsSeen`). The kernel keeps no such date, so a row the sampler
 * never saw reads "brak zapisu" - never "nigdy" - with the start of the
 * recording in the tooltip. Where the node cannot measure sessions at all the
 * cell is a dash with the sessions card's reason.
 */
export function lastSeenHtml(t, sessions, seen, seenSince, identity) {
  if (t?.sessionsKnown !== true) {
    return `<span class="text-3" title="${escapeAttr(sessionsEmptyText(t))}">-</span>`;
  }
  const id = String(identity || '').toLowerCase();
  if ((sessions || []).some((s) => String(s.user || '').toLowerCase() === id)) return escapeHtml(T('targets.last_now'));
  const row = (seen || []).find((r) => String(r.initiator || '').toLowerCase() === id);
  // The node refreshes a live session's `last_seen_at` at most once a minute
  // (`db::SEEN_REFRESH_SECS`), so the tooltip says the date is to the minute.
  if (row?.lastSeenAt) return `<span title="${escapeAttr(T('targets.last_seen_hint', { ago: fmtAgo(row.lastSeenAt) }))}">${escapeHtml(fmtDate(row.lastSeenAt))}</span>`;
  const since = seenSince ? fmtDate(seenSince) : '-';
  return `<span class="text-3" title="${escapeAttr(T('targets.last_none_hint', { date: since }))}">${escapeHtml(T('targets.last_none'))}</span>`;
}

const LISTEN_KEYS = {
  listening: 'targets.listen_listening',
  target_disabled: 'targets.listen_target_disabled',
  not_listening: 'targets.listen_not_listening',
  // RDMA listeners 2026-09-27: read from the kernel's RDMA CM table.
  no_rdma_device: 'targets.listen_no_rdma_device',
  listener_lost: 'targets.listen_listener_lost',
  // Other targets share the lost listener (an nvmet port, an iSCSI np):
  // stopping this one alone does not bring it back.
  listener_lost_shared: 'targets.listen_listener_lost_shared',
  // From a node before that measurement: its RDMA portals were not measured.
  rdma: 'targets.listen_rdma',
};

/** A listener's or a session's transport as one short word ("iSER (RDMA)"). */
const TRANSPORT_WORD = { tcp: 'targets.transport_word_tcp', iser: 'targets.transport_word_iser', rdma: 'targets.transport_word_rdma' };
export const transportWord = (transport) => (TRANSPORT_WORD[transport] ? T(TRANSPORT_WORD[transport]) : '');

/** An RDMA listener - its own row in "Portal i transport". */
export const isRdmaListen = (l) => l?.transport === 'iser' || l?.transport === 'rdma';

/**
 * "Nasłuch targetu" (MAJOR 27 §L.7): the node's per-listener reading of
 * configfs, `/proc/net/tcp` and - for RDMA - the kernel's RDMA CM table.
 * One listener reads as its state; several name their portal first. The
 * RDMA devices a listener is bound on follow its state by kernel name. A
 * state this build does not know - or none at all (an older node) - is
 * "Nie zmierzono", never a guess.
 */
export function listenText(listen) {
  const list = Array.isArray(listen) ? listen : [];
  const word = (l) => {
    const text = T(LISTEN_KEYS[l?.state] || 'targets.listen_unknown');
    const devices = (Array.isArray(l?.rdmaDevices) ? l.rdmaDevices : []).filter(Boolean);
    return devices.length && l?.state in LISTEN_KEYS ? `${text} · ${T('targets.listen_on_devices', { devices: devices.join(', ') })}` : text;
  };
  if (!list.length) return T('targets.listen_unknown');
  if (list.length === 1) return word(list[0]);
  return list.map((l) => `${l.address}:${l.port} (${transportWord(l.transport) || transportLabel(l.transport)}) - ${word(l)}`).join('; ');
}

/**
 * A session's "Czas trwania": from the sampler's first sighting of THIS
 * session (`connectedAt`), so it is an "at least" - the tooltip says so.
 */
export function sessionDurationHtml(connectedAt, now = Date.now()) {
  const since = parseServerTs(connectedAt);
  if (!since) return '<span class="text-3">-</span>';
  const text = fmtDuration(Math.max(0, (now - since.getTime()) / 1000));
  return `<span title="${escapeAttr(T('targets.duration_hint', { since: fmtDate(connectedAt) }))}">${escapeHtml(text)}</span>`;
}

/**
 * A session's "Adres" with what it runs over after it ("10.10.0.21 iSER
 * (RDMA)") - only where the node read the transport from the kernel, and
 * only when it is not plain TCP: n19 shows a TCP session as its address.
 */
export function sessionAddressHtml(s) {
  if (!s?.address) return '<span class="text-3">-</span>';
  const word = s.transport === 'tcp' ? '' : transportWord(s.transport);
  return `<span class="mono">${escapeHtml(s.address)}</span>${word ? ` <span class="text-xs text-3" data-testid="session-transport">${escapeHtml(word)}</span>` : ''}`;
}

/** A session's "Stan" as the kernel names it (`LOGGED_IN`, nvmet `ready`). */
export function sessionStateHtml(state) {
  const text = String(state || '');
  if (!text) return '<span class="text-3">-</span>';
  const ok = text === 'LOGGED_IN' || text === 'ready' || text === 'live';
  return `<tf-chip size="sm" status="${ok ? 'ok' : 'warn'}" label="${escapeAttr(text)}"></tf-chip>`;
}

/**
 * Why "Rozłącz" is not offered on this target, or '' when it is (owner
 * defaults D2/D4): no per-session reset without an allowlist, and none for
 * NVMe-oF - where the kernel publishes no controllers, and where it does, the
 * per-host mechanism is not measured yet.
 */
export function resetUnavailableText(t) {
  if (!t) return '';
  if (t.protocol === 'nvmet') return T(t.sessionsKnown === true ? 'targets.reset_nvmet_unmeasured' : 'targets.reset_nvmet_no_debugfs');
  if (!(t.initiators || []).length) return T('targets.reset_no_allowlist');
  return '';
}

/**
 * Whether the target is allowlisted (wave 14, migration 30): the node's flag,
 * or - from an older node that does not send it - a non-empty list. An
 * allowlisted target with an EMPTY list is closed to everybody.
 */
export const targetAllowlisted = (t) => Boolean(t?.allowlistMode) || (t?.initiators || []).length > 0;

/**
 * One IQN/NQN per line; blanks and duplicates fall away.
 *
 * Delegates to the wizard's parser rather than repeating it: the two used to
 * differ - the wizard lower-cased, this did not - so the same paste produced
 * two different allowlists depending on which window the admin happened to
 * open. Neither lower-cases now (an NQN is matched with `strcmp`), and there
 * is one rule instead of two.
 */
export const parseInitiators = (text) => parseHostNqns(text);

/**
 * `siblings` is the node's other targets. The detail window needs them for the
 * same reason the wizard does: an nvmet host NQN is a NODE-WIDE object that
 * carries the DH-HMAC-CHAP key, so adding one here can collide with another
 * target - and the node refuses such a save. Without the list this window
 * showed no warning at all, and it is the surface an admin edits an allowlist
 * from.
 */
export function openTargetDetail(screen, targetId, { body, capabilities = null, siblings = [], onChange = null } = {}) {
  const win = document.createElement('section');
  const sourceNodeId = screen.nodeId;
  const isCurrent = () => win.isConnected && !screen.disposed && screen.nodeId === sourceNodeId;
  const admin = Boolean(screen.isAdmin);
  win.className = 'nas-target-detail';
  // Built once for the visit. Everything that comes from the node is written
  // into addressed places by `paint`, so neither a poll nor a manual reload
  // replaces a node whose value did not change - the open "edit hosts" field
  // keeps its caret, and a failed reload leaves the last good read on screen
  // under an error line instead of blanking the pane.
  //
  // No heading or back button of its own (n19): the shell's one breadcrumb
  // reads "TentaNas › helios › Udostępnianie › vm-store", and its
  // "Udostępnianie" level is the way back - also once the target is gone.
  const setCrumbs = (name) => screen.setCrumbTail?.([
    { label: T('tabs.shares'), act: 'shares', query: `node=${sourceNodeId}&tab=shares` },
    ...(name ? [{ label: name }] : []),
  ]);
  setCrumbs(null);
  win.innerHTML = `<div slot="body" class="stack"><div data-part="error" ${SLOT}></div><div data-part="content" ${SLOT}></div></div>
    <div data-part="footer" ${SLOT}></div>`;
  body.replaceChildren(win);
  const content = win.querySelector('[data-part="content"]');
  slotEl(content, true, 'loading', `<div class="muted">${escapeHtml(I18n.t('common.loading'))}</div>`);
  const state = {
    target: null, sessions: [], preview: '', initiatorsText: '', capabilities, siblings, error: '', gone: false,
    // "Opis" per initiator: the node's until the admin edits one, then a
    // draft that the "Zapisz" button sends with the list (`descriptionsDirty`).
    descriptions: {}, descriptionsDirty: false,
    // The sampler's "Ostatnie połączenie" and the per-portal "Nasłuch".
    seen: [], seenSince: '', listen: [], rdmaPeers: [], rdmaPeersState: '',
    // Wave 14: open on record, but the kernel holds an allowlist the row
    // does not - every apply is refused until a deliberate open.
    openBlocked: false,
  };
  let loadSeq = 0;
  // TargetGet-only reads since the list was last read (see LIST_EVERY_POLLS).
  let listAge = Infinity;

  // `withList` asks for the node's target list too. It is what the shared-
  // host warning and the portal card read, and for an NVMe-oF target it
  // costs the node a privileged session read of its own - the same one
  // TargetGet already makes. So a poll sends TargetGet alone, and the list
  // rides along on the first read, on an admin's refresh or edit, and once
  // every LIST_EVERY_POLLS reads (wave-4 critic minor 9).
  const load = async ({ withList = false } = {}) => {
    if (!isCurrent() || state.gone) return false;
    const seq = ++loadSeq;
    const requestDraft = state.initiatorsText;
    const hasDraft = state.target && (state.initiatorsText !== (state.target.initiators || []).join('\n') || state.descriptionsDirty);
    // One read in every LIST_EVERY_POLLS carries the list.
    const readList = withList || listAge + 1 >= LIST_EVERY_POLLS;
    try {
      const [r, list] = await Promise.all([
        screen.nas('tentaNasTargetGetRequest', { targetId }),
        readList ? screen.nas('tentaNasTargetsListRequest', {}).catch(() => null) : null,
      ]);
      // A newer read (the poll and a click can overlap) owns the screen.
      if (!isCurrent() || seq !== loadSeq) return false;
      // The list is a second, optional read: when only it fails, what the
      // last one said about the node's interfaces and other targets stands.
      if (list) {
        state.capabilities = list.capabilities || null;
        state.siblings = list.targets || siblings;
        listAge = 0;
      } else {
        listAge += 1;
      }
      state.target = r.target;
      state.sessions = r.sessions || [];
      state.preview = r.configPreview || '';
      state.seen = r.initiatorsSeen || [];
      state.seenSince = r.seenSince || '';
      state.listen = r.listen || [];
      state.rdmaPeers = Array.isArray(r.rdmaPeers) ? r.rdmaPeers : [];
      state.rdmaPeersState = String(r.rdmaPeersState || '');
      state.openBlocked = r.openBlocked === true;
      state.error = '';
      if (!hasDraft && state.initiatorsText === requestDraft) {
        state.initiatorsText = (r.target.initiators || []).join('\n');
        state.descriptions = { ...(r.target.initiatorDescriptions || {}) };
      }
    } catch (e) {
      if (!isCurrent() || seq !== loadSeq) return false;
      // Another admin deleted it (or it left this organisation): that is not
      // a transient read error to retry every 10 s under a live Delete
      // button. The pane says the target is gone and the poll ends.
      if (errCode(e) === 'NotFound') {
        state.gone = true;
        state.error = '';
        paint();
        return false;
      }
      state.error = errMessage(e);
      paint();
      return false;
    }
    paint();
    return true;
  };

  // The same node-wide-host warning the wizard shows, on the other surface an
  // allowlist is edited from - and with the SAME sentence-picking rule.
  // Hard-coding `dhchap_hosts_shared` here advised "set the same key here" in
  // a window that has no key field, on targets that have no key: this passes
  // the target's own method to the one function that chooses.
  const sharedWarningHtml = (t) => {
    const shared = sharedHostWarning(
      state.siblings,
      t.protocol,
      parseInitiators(state.initiatorsText),
      t.targetId,
      // The whole `auth`, not just the method: a saved row that says `dhchap`
      // with no stored secret holds nothing on the shared object, and the
      // server skips it for that reason too.
      t.auth,
    );
    // The wizard's own amber block, spelled the same way: the base
    // `.wizard-warning` (no modifier) with the `alert` icon. `warningHtml`
    // only knows `info` and `danger`, and neither is what this is.
    const sharedHtml = shared
      ? `<div class="wizard-warning">${sprite('alert')}<div>${escapeHtml(T(shared.key, { nqns: shared.nqns, targets: shared.targets }))}</div></div>`
      : '';
    // The shape check the wizard has, on the surface that did not: this window
    // can save an allowlist too, and an NQN the node refuses came back as a
    // raw catalog string after the sudo prompt. nvmet only - an iSCSI ACL is
    // an IQN and has its own alphabet.
    const invalid = t.protocol === 'nvmet' ? invalidHostNqns(state.initiatorsText) : [];
    const invalidHtml = invalid.length
      ? `<div class="wizard-warning danger">${sprite('alert')}<div>${escapeHtml(T('wizard_target.host_nqn_invalid', { nqns: invalid.join(', ') }))}</div></div>`
      : '';
    // Owner decision 2026-09-29: an emptied allowlist CLOSES the target -
    // nobody logs in, and the removed clients' sessions are dropped. Said
    // here while the admin edits, and confirmed again on save.
    const emptied = targetAllowlisted(t) && (t.initiators || []).length > 0 && parseInitiators(state.initiatorsText).length === 0;
    const emptiedHtml = emptied
      ? `<div class="wizard-warning danger" data-testid="allowlist-last-warning">${sprite('alert')}<div>${escapeHtml(T(closingKey('warning', t)))}</div></div>`
      : '';
    return sharedHtml + invalidHtml + emptiedHtml;
  };

  const updateHosts = () => {
    const t = state.target;
    const hostsTable = win.querySelector('#nas-td-hosts');
    if (!t || !hostsTable) return;
    setRowsIfChanged(hostsTable, parseInitiators(state.initiatorsText).map((identity) => ({
      identity,
      shown: hostIdentityHtml(identity),
      description: state.descriptions[identity] ? escapeHtml(state.descriptions[identity]) : '<span class="text-3">-</span>',
      connected: hostConnectionHtml(t, state.sessions, identity),
      last: lastSeenHtml(t, state.sessions, state.seen, state.seenSince, identity),
      auth: authChipHtml(t.auth),
      shared: state.capabilities ? state.siblings.filter((other) => other.targetId !== t.targetId && other.protocol === t.protocol && (other.initiators || []).includes(identity)).map((other) => other.name).join(', ') || '-' : T('targets.portal_unknown'),
    })));
    patchHtml(win.querySelector('#nas-td-shared'), sharedWarningHtml(t));
  };

  const openPortalSelection = (portalSelection = null) => {
    openTargetWizard(screen, { target: state.target, capabilities: state.capabilities, targets: state.siblings, onDone: () => { onChange?.(); load({ withList: true }); }, selectPortal: true, portalSelection, isCurrent });
  };

  // Listeners belong to the skeleton, so they are bound exactly once, when it
  // is built; every handler reads the CURRENT target at the time it runs.
  const wireDetail = () => {
    const hostsTable = win.querySelector('#nas-td-hosts');
    if (admin) hostsTable.rowActions = (row, idx, currentRow) => {
      const live = () => currentRow?.() ?? row;
      const wrap = document.createElement('div');
      wrap.className = 'tf-table__cell-row';
      wrap.innerHTML = `<tf-button variant="ghost" size="sm" icon="edit" data-act="edit-description" title="${escapeAttr(T('targets.edit_description'))}"></tf-button>`
        + `<tf-button variant="ghost" tone="critical" size="sm" icon="trash" data-act="remove-initiator">${escapeHtml(T('targets.remove_initiator'))}</tf-button>`;
      wrap.querySelector('[data-act="edit-description"]').addEventListener('click', (e) => {
        e.stopPropagation();
        const identity = live().identity;
        openDescriptionDialog(identity, state.descriptions[identity] || '', (text) => {
          const next = { ...state.descriptions };
          if (text) next[identity] = text; else delete next[identity];
          state.descriptions = next;
          state.descriptionsDirty = true;
          updateHosts();
        });
      });
      wrap.querySelector('[data-act="remove-initiator"]').addEventListener('click', (e) => {
        e.stopPropagation();
        const identity = live().identity;
        state.initiatorsText = parseInitiators(state.initiatorsText).filter((host) => host !== identity).join('\n');
        win.querySelector('#nas-td-initiators').value = state.initiatorsText;
        updateHosts();
      });
      return wrap;
    };
    win.querySelector('#nas-td-initiators')?.addEventListener('input', (e) => { state.initiatorsText = e.target.value; updateHosts(); });
  };

  const paint = () => {
    const errorHost = win.querySelector('[data-part="error"]');
    setText(slotEl(errorHost, Boolean(state.error), 'error', '<div class="num-err" data-testid="target-load-error"></div>'), state.error);
    if (state.gone) {
      // Nothing of the target is left to act on: no footer, no detail.
      slotEl(win.querySelector('[data-part="footer"]'), false);
      slotEl(content, true, 'gone', `<tf-empty-state icon="target" data-testid="target-gone" title="${escapeAttr(T('targets.gone_title'))}" message="${escapeAttr(T('targets.gone_detail'))}"></tf-empty-state>`);
      return;
    }
    const t = state.target;
    if (!t) {
      // Nothing read yet: the error line is the whole pane.
      slotEl(content, !state.error, 'loading', `<div class="muted">${escapeHtml(I18n.t('common.loading'))}</div>`);
      return;
    }
    const built = content.firstElementChild?.dataset.part !== 'detail';
    slotEl(content, true, 'detail', targetDetailHtml(admin, t.protocol));
    slotEl(win.querySelector('[data-part="footer"]'), true, 'footer', targetFooterHtml(admin));
    if (built) wireDetail();

    const drifted = portalDrifted(t, state.capabilities);
    const portal = (t.portals || [])[0];
    const interfaces = state.capabilities?.interfaces;
    const owners = Array.isArray(interfaces) && portal
      ? [...new Set(interfaces.filter((i) => i.supported && i.address === portal.address).map((i) => i.name))]
      : null;
    const field = (name) => win.querySelector(`[data-f="${name}"]`);

    // Written on every paint and changed only when the name does
    // (`setCrumbTail` compares its markup): once, in practice.
    setCrumbs(t.name);
    const drift = slotEl(win.querySelector('[data-part="drift"]'), drifted, 'drift', driftBannerHtml(admin));
    const stateText = targetStateText(t);
    const stateTitle = targetStateTitle(t);
    if (drift) {
      const detail = slotEl(drift.querySelector('[data-part="drift-detail"]'), Boolean(stateText), 'detail', '<p></p>');
      setText(detail, stateText);
      setAttr(detail, 'title', stateTitle);
    }
    setText(field('name'), t.name);
    const protocolChip = protocolChipHtml(t.protocol);
    slotEl(win.querySelector('[data-part="protocol"]'), true, protocolChip, protocolChip);
    const stateHtml = stateChip(t) || `<tf-chip size="sm" status="ok" dot label="${escapeAttr(T('targets.state_active'))}"></tf-chip>`;
    slotEl(win.querySelector('[data-part="state"]'), true, stateHtml, stateHtml);
    const stateDetail = slotEl(win.querySelector('[data-part="state-detail"]'), Boolean(stateText) && !drifted, 'detail', '<p class="text-3"></p>');
    setText(stateDetail, stateText);
    setAttr(stateDetail, 'title', stateTitle);
    const lun = (t.luns || [])[0];
    setText(field('wwn'), t.wwn);
    setText(field('lun'), lun ? `${lun.source} · ${fmtBytes(lun.sizeBytes)}${lun.thin ? ' · thin' : ''}` : '-');
    setText(field('sessions-count'), sessionsCountLabel(t));
    setText(field('created'), t.createdAt ? fmtAgo(t.createdAt) : '-');

    // Portal: the rows are keyed by what they name, and only their values move.
    const portalRows = portal ? [
      ['targets.portal_configured', `${portal.address}:${portal.port}`],
      ['targets.portal_expected', portal.interface || T('targets.all_interfaces')],
      ['targets.portal_current_addresses', Array.isArray(interfaces) ? bindableAddresses(state.capabilities, portal.interface).join(', ') || '-' : T('targets.portal_unknown')],
      ['targets.portal_actual', !portal.interface ? T('targets.all_interfaces') : owners ? owners.join(', ') || T('targets.portal_no_owner') : T('targets.portal_unknown')],
      ['targets.portal_transport', [...new Set(t.portals.map((p) => transportLabel(p.transport)))].join(' + ')],
      // The TCP socket(s) and - as their own row, RDMA listeners 2026-09-27 -
      // the RDMA listener(s): an iSER portal has one of each.
      ['targets.portal_exposure', listenText((state.listen || []).filter((l) => !isRdmaListen(l)))],
      ...((state.listen || []).some(isRdmaListen) ? [['targets.portal_exposure_rdma', listenText(state.listen.filter(isRdmaListen))]] : []),
      // n19: an iSCSI target without iSER says so ("iSER (RDMA): wyłączony").
      // Muted like the mockup's "wyłączony": a value that says "nothing here".
      ...(t.protocol !== 'nvmet' && !t.portals.some((p) => p.transport === 'iser') ? [['targets.portal_iser', T('targets.portal_iser_off'), 'muted']] : []),
    ] : [];
    const rowSpec = ([key, value, look]) => ({ key, label: T(key), value, testid: key.slice('targets.'.length), mono: look !== 'muted', muted: look === 'muted' });
    paintValueRows(win.querySelector('[data-part="portal-a"]'), portalRows.slice(0, 3).map(rowSpec));
    paintValueRows(win.querySelector('[data-part="portal-b"]'), portalRows.slice(3).map(rowSpec));
    slotEl(win.querySelector('[data-part="portal-refresh"]'), !drifted, 'refresh', `<tf-button size="sm" variant="secondary" icon="refresh" data-act="refresh">${escapeHtml(T('targets.portal_refresh'))}</tf-button>`);
    paintValueRows(win.querySelector('#nas-td-groups'), (t.portGroups || []).map((g) => ({
      key: `group:${g.groupId}`,
      label: T('targets.port_group_row', { n: g.groupId }),
      value: `${groupStateLabel(g.state)}${g.preferred ? ` · ${T('targets.group_preferred')}` : ''}`,
    })));
    const interfacesBox = slotEl(win.querySelector('[data-part="interfaces"]'), drifted, 'interfaces', interfacesSectionHtml());
    const interfaceTable = interfacesBox?.querySelector('#nas-td-interfaces');
    if (interfaceTable) {
      if (admin && !interfaceTable.rowActions) interfaceTable.rowActions = (row, idx, currentRow) => {
        const live = () => currentRow?.() ?? row;
        const button = document.createElement('tf-button');
        button.setAttribute('size', 'sm');
        button.setAttribute('variant', 'secondary');
        button.setAttribute('data-act', 'pick-interface');
        button.textContent = T('targets.portal_pick_interface');
        if (!row._supported || row.address !== primaryAddress(state.capabilities, row.interface)) {
          button.setAttribute('disabled', '');
          button.setAttribute('title', T('targets.portal_available_note'));
        }
        button.addEventListener('click', () => openPortalSelection(live().interface));
        return button;
      };
      setRowsIfChanged(interfaceTable, (interfaces || []).map((i) => ({ address: i.address, interface: i.name, network: T(i.shared ? 'targets.portal_network_shared' : 'targets.portal_network_storage'), _supported: i.supported })));
    }

    // Sessions: a table, the "not measured" state or a measured zero.
    setAttr(field('sessions-chip'), 'label', sessionsCountLabel(t));
    const sessionsHost = win.querySelector('[data-part="sessions"]');
    if (state.sessions.length) {
      // n19: Initiator | Adres | Czas trwania | Stan | Akcje. The identity is
      // the client's own IQN/NQN (truncated as n19 shows it); no session id,
      // ISID, TSIH or controller id exists on the wire to be shown.
      const table = slotEl(sessionsHost, true, 'table', `<tf-table id="nas-td-sessions">
        <tf-column key="identity" label="${escapeAttr(T('targets.col_session_initiator'))}" renderer="html" fill></tf-column>
        <tf-column key="address" label="${escapeAttr(T('targets.col_session_address'))}" renderer="html"></tf-column>
        <tf-column key="duration" label="${escapeAttr(T('targets.col_session_duration'))}" renderer="html"></tf-column>
        <tf-column key="state" label="${escapeAttr(T('targets.col_session_state'))}" renderer="html"></tf-column>
      </tf-table>`);
      if (admin && !table.rowActions) {
        table.rowActions = (row, idx, currentRow) => {
          const live = () => currentRow?.() ?? row;
          if (!row._resettable) return null;
          const button = document.createElement('tf-button');
          button.setAttribute('variant', 'ghost');
          button.setAttribute('tone', 'critical');
          button.setAttribute('size', 'sm');
          button.setAttribute('icon', 'power');
          button.setAttribute('data-act', 'disconnect');
          button.setAttribute('title', T('targets.disconnect'));
          button.addEventListener('click', (e) => {
            e.stopPropagation();
            const cur = state.target;
            if (cur) openDisconnectDialog(screen, cur, live()._identity, () => { onChange?.(); load(); }, isCurrent);
          });
          return button;
        };
      }
      const now = Date.now();
      // Owner default D2/D4: "Rozłącz" only for an allowlisted iSCSI initiator.
      const resettable = !resetUnavailableText(t);
      setRowsIfChanged(table, state.sessions.map((s) => ({
        _identity: s.user || '',
        _resettable: resettable && (t.initiators || []).includes(s.user),
        identity: s.user ? hostIdentityHtml(s.user) : `<span class="text-3">${escapeHtml(T('targets.session_unnamed'))}</span>`,
        address: sessionAddressHtml(s),
        duration: sessionDurationHtml(s.connectedAt, now),
        state: sessionStateHtml(s.state),
      })));
    } else if (t.sessionsKnown !== true) {
      const empty = slotEl(sessionsHost, true, 'unmeasured', `<tf-empty-state icon="users" title="${escapeAttr(T('targets.sessions_unmeasured'))}"></tf-empty-state>`);
      setAttr(empty, 'message', sessionsEmptyText(t));
    } else {
      setText(slotEl(sessionsHost, true, 'none', '<div class="muted"></div>'), sessionsEmptyText(t));
    }

    // NVMe-oF over RDMA (owner decision 2026-09-28): connections per peer
    // address from the kernel's RDMA table, which names no host.
    paintRdmaPeers(win.querySelector('[data-part="rdma-peers"]'), t.protocol === 'nvmet' ? state.rdmaPeers : [], t.protocol === 'nvmet' ? state.rdmaPeersState : '');

    // Where "Rozłącz" is not offered, the sessions card says why (D2/D4).
    const resetNote = resetUnavailableText(t);
    const resetHost = slotEl(win.querySelector('[data-part="reset-note"]'), Boolean(resetNote) && (state.sessions.length > 0 || t.protocol === 'nvmet'), 'note', '<p class="muted" data-testid="reset-note"></p>');
    setText(resetHost, resetNote);

    // The allowlist field follows the node only while the admin has no draft
    // of their own in it (`load` keeps `initiatorsText` in that case).
    setAttr(win.querySelector('#nas-td-initiators'), 'value', state.initiatorsText);
    // An empty list means OPEN - or, on an allowlisted target (wave 14),
    // CLOSED to everybody. The empty table says which.
    const allowlisted = targetAllowlisted(t);
    setAttr(win.querySelector('#nas-td-hosts'), 'empty-message', T(allowlisted ? 'targets.no_initiators_closed' : 'targets.no_initiators'));
    updateHosts();
    // "Otwórz dla wszystkich": the one road from an allowlist to an open
    // target, and the way out of one the kernel keeps closed.
    // Not on an NVMe-oF subsystem with DH-HMAC-CHAP: its keys live on the
    // allowed hosts, so the node refuses to open it - the button is off and
    // its reason is shown under the list instead of after a retype and sudo.
    const openable = admin && (allowlisted || state.openBlocked);
    const openRefused = openable && t.protocol === 'nvmet' && (t.auth?.method || 'none') !== 'none';
    slotEl(win.querySelector('[data-part="open-all"]'), openable, openRefused ? 'open-all-off' : 'open-all',
      `<tf-button size="sm" variant="secondary" tone="critical" icon="unlock" data-act="open-all" data-testid="open-all"${openRefused ? ` disabled title="${escapeAttr(T('refusal.target_open_nvmet_auth'))}"` : ''}>${escapeHtml(T('targets.open_all'))}</tf-button>`);
    setText(slotEl(win.querySelector('[data-part="open-all-reason"]'), openRefused, 'reason', '<p class="muted" data-testid="open-all-reason"></p>'), T('refusal.target_open_nvmet_auth'));
    slotEl(win.querySelector('[data-part="open-blocked"]'), state.openBlocked, 'blocked',
      `<div class="wizard-warning danger" data-testid="open-blocked">${sprite('alert')}<div><b>${escapeHtml(T('targets.open_blocked_title'))}</b> ${escapeHtml(T('targets.open_blocked_note'))}</div></div>`);

    const authChip = authChipHtml(t.auth);
    slotEl(win.querySelector('[data-part="auth-chip"]'), true, authChip, authChip);
    setText(field('auth-method'), authLabel(t.auth?.method));
    // "CHAP · initiator1", as n19 writes it: the separator travels with the
    // user name, so a method without one ends the line.
    const authUser = slotEl(win.querySelector('[data-part="auth-user"]'), Boolean(t.auth?.username), 'user', '<span class="nas-auth-user"><span class="text-3">·</span><span class="mono"></span></span>');
    setText(authUser?.querySelector('.mono'), t.auth?.username || '');
    const secret = (set) => (set ? '••••••••••••' : '-');
    const authRows = t.auth?.method && t.auth.method !== 'none' ? (t.protocol === 'nvmet' ? [
      ['targets.auth_hash', t.auth.dhchapHash || '-'],
      ['targets.auth_dhgroup', t.auth.dhchapDhgroup || '-'],
      ['wizard_target.dhchap_key', secret(t.auth.secretSet)],
      ['wizard_target.dhchap_ctrl_key', secret(t.auth.mutualSecretSet)],
    ] : [
      ['wizard_target.auth_user', t.auth.username || '-'],
      ['wizard_target.auth_secret', secret(t.auth.secretSet)],
      ['wizard_target.auth_mutual_user', t.auth.mutualUsername || '-'],
      ['wizard_target.auth_mutual_secret', secret(t.auth.mutualSecretSet)],
    ]).map(([key, value]) => ({ key, label: T(key), value, mono: true })) : [];
    paintValueRows(win.querySelector('[data-part="auth-a"]'), authRows.slice(0, 2));
    paintValueRows(win.querySelector('[data-part="auth-b"]'), authRows.slice(2));

    setText(win.querySelector('#nas-td-preview'), state.preview);
    setText(field('delete-title'), T('targets.delete_title', { name: t.name }));
    setText(field('delete-keep'), T('targets.delete_keep_volume', { source: lun?.source || '-' }));
    const pause = win.querySelector('[data-act="pause"]');
    setAttr(pause, 'icon', t.enabled ? 'pause' : 'play');
    setAttr(pause, 'label', t.enabled ? T('targets.pause') : T('targets.resume'));
  };

  // ONE click listener for the visit: buttons come and go with the data (the
  // drift banner's, the portal card's refresh), and each handler acts on the
  // target as it is NOW, never as it was when a button was made.
  win.addEventListener('click', (event) => {
    const el = event.target.closest?.('[data-act]');
    if (!el || !win.contains(el) || el.hasAttribute('disabled')) return;
    const act = el.dataset.act;
    if (act === 'refresh') { load({ withList: true }); return; }
    const t = state.target;
    if (!t || !isCurrent()) return;
    switch (act) {
      case 'save': saveAllowlist(); return;
      // The node's real target list, not `[t]`: `sharedHostTargets` excludes
      // the target being edited, so a one-element list always filtered to
      // empty and this path - the ordinary way to edit an existing target -
      // showed no shared-host warning at all.
      case 'edit': openTargetWizard(screen, { target: t, capabilities: state.capabilities, targets: state.siblings, onDone: () => { onChange?.(); load({ withList: true }); }, isCurrent }); return;
      case 'repick-portal': openPortalSelection(); return;
      case 'delete': openTargetDeleteDialog(screen, t, () => { onChange?.(); if (isCurrent()) screen.openTarget(null); }, isCurrent); return;
      case 'open-all': openTargetOpenDialog(screen, t, () => { onChange?.(); if (win.isConnected) load({ withList: true }); }, isCurrent); return;
      case 'pause':
        setTargetEnabled(screen, t, !t.enabled, changed, isCurrent);
        return;
      default:
    }
  });

  // What a change made of the target is known when its job ends, not when it starts.
  const changed = () => { onChange?.(); if (win.isConnected) load(); };

  const saveAllowlist = async () => {
    const t = state.target;
    if (!t.auth) {
      // NEVER send `null` here. `target_auth_columns` reads a missing `auth`
      // as "the admin chose no authentication" and wipes every stored secret -
      // so an allowlist edit would silently turn an authenticated target into
      // an open one. `to_protocol` always fills this in, so this is a guard
      // against a future response shape, not a case seen today; it fails loudly
      // instead of downgrading.
      toast(T('targets.save_auth_missing'), 'error');
      return;
    }
    // The same gate the wizard puts on its Next button. The amber block below
    // the field NAMES a malformed NQN, but naming it and then sending it
    // anyway leaves the admin with a raw catalog string after the sudo prompt
    // - one list, two surfaces, two rules, which is the shape that keeps
    // coming back on this pair of windows.
    const badNqns = t.protocol === 'nvmet' ? invalidHostNqns(state.initiatorsText) : [];
    if (badNqns.length) {
      toast(T('wizard_target.host_nqn_invalid', { nqns: badNqns.join(', ') }), 'error');
      return;
    }
    const initiators = parseInitiators(state.initiatorsText);
    // Emptying the list closes the target (owner decision 2026-09-29): a
    // confirmation that says so first, and nothing is sent without it.
    if ((t.initiators || []).length && !initiators.length && !(await confirmClosing(t))) return;
    // Only the listed initiators' descriptions travel: the node refuses a
    // description for an initiator that is not on the list.
    const initiatorDescriptions = Object.fromEntries(initiators
      .filter((i) => String(state.descriptions[i] || '').trim())
      .map((i) => [i, String(state.descriptions[i]).trim()]));
    const res = await screen.withSudo((sudoPassword) => screen.nas('tentaNasTargetUpdateRequest', {
      targetId,
      // Saving the allowlist changes the allowlist. The portal stays where the
      // admin put it - see `setTargetEnabled` for what sending it used to do.
      portals: [],
      auth: t.auth,
      initiators,
      initiatorDescriptions,
      portGroups: t.portGroups || [],
      confirmAllInterfaces: (t.portals || []).some((p) => !p.interface),
      enabled: t.enabled,
      sudoPassword,
    }, { timeoutMs: ADMIN_TIMEOUT_MS }), T('targets.save'), isCurrent);
    if (!res) return;
    followResponse(screen, res, changed, T('targets.saved_done', { name: t.name }));
    state.target.initiators = initiators;
    state.target.initiatorDescriptions = initiatorDescriptions;
    state.descriptionsDirty = false;
    if (win.isConnected) load();
  };

  // n19: "Odczyt z jądra przy każdym odświeżeniu" - the node reads the kernel
  // on every TargetGet, so a modest poll keeps the sessions, the state and
  // the portal owner current while the detail is open. It stops by itself
  // once the pane is gone (another target, another tab, another node), and
  // once the TARGET is gone.
  const poll = async () => {
    await load();
    if (isCurrent() && !state.gone) screen.later(poll, POLL_TARGET_DETAIL_MS);
  };
  poll();
  return win;
}

// How many TargetGet-only reads pass between two reads of the node's target
// list in the open detail: once a minute at POLL_TARGET_DETAIL_MS.
const LIST_EVERY_POLLS = 6;

// How often the open target detail reads the target again. The node answers
// TargetGet from the kernel, so this is what keeps the sessions and the state
// honest while the admin looks at them - modest, because nothing here moves
// by the second.
const POLL_TARGET_DETAIL_MS = 10_000;

// The detail's skeleton: labels, section heads and addressed empty places.
// Nothing in it comes from the target, so it is built once per visit; `paint`
// fills it.
function targetDetailHtml(admin, protocol) {
  const nvmet = protocol === 'nvmet';
  // n19a (iSCSI): IQN | Opis | Stan | Ostatnie połączenie. n19b (NVMe-oF):
  // NQN | Opis | Uwierzytelnienie | Używany też przez.
  const hostColumns = nvmet
    ? `<tf-column key="shown" label="${escapeAttr(T('targets.col_host_nqn'))}" renderer="html" fill></tf-column><tf-column key="description" label="${escapeAttr(T('targets.col_description'))}" renderer="html"></tf-column><tf-column key="auth" label="${escapeAttr(T('targets.col_auth'))}" renderer="html"></tf-column><tf-column key="shared" label="${escapeAttr(T('targets.host_shared'))}"></tf-column>`
    : `<tf-column key="shown" label="${escapeAttr(T('targets.col_initiator_iqn'))}" renderer="html" fill></tf-column><tf-column key="description" label="${escapeAttr(T('targets.col_description'))}" renderer="html"></tf-column><tf-column key="connected" label="${escapeAttr(T('targets.host_state'))}" renderer="html"></tf-column><tf-column key="last" label="${escapeAttr(T('targets.col_last_seen'))}" renderer="html"></tf-column>`;
  return `<div class="stack" data-part="detail">
    <div data-part="drift" ${SLOT}></div>
    <section class="nas-target-card">
    <div class="section-card-head"><h3 class="title">${sprite('target')} <span data-f="name"></span></h3><div class="row"><span data-part="protocol" ${SLOT}></span><span data-part="state" ${SLOT}></span></div></div>
    <div data-part="state-detail" ${SLOT}></div>
    <div class="nas-target-grid"><div class="stat-rows">
      <div class="sr"><span class="k">${escapeHtml(T('targets.wwn'))}</span><span class="v mono" data-f="wwn"></span></div>
      <div class="sr"><span class="k">${escapeHtml(T('targets.lun'))}</span><span class="v mono" data-f="lun"></span></div>
    </div><div class="stat-rows">
      <div class="sr"><span class="k">${escapeHtml(T('targets.sessions_title'))}</span><span class="v" data-testid="target-sessions-count" data-f="sessions-count"></span></div>
      <div class="sr"><span class="k">${escapeHtml(T('targets.created'))}</span><span class="v" data-f="created"></span></div>
    </div></div></section>
    <section class="nas-target-card" data-testid="target-portal-card">
    <div class="section-card-head"><h3 class="title">${sprite('globe')} ${escapeHtml(T('targets.portal_section'))}</h3><span data-part="portal-refresh" ${SLOT}></span></div>
    <div class="nas-target-grid"><div class="stat-rows" data-part="portal-a"></div><div class="stat-rows" data-part="portal-b"></div></div>
    <div class="section-card-head"><h3 class="title">${sprite('layers')} ${escapeHtml(T('targets.port_groups'))}</h3></div>
    <div class="stat-rows" id="nas-td-groups"></div>
    <div data-part="interfaces" ${SLOT}></div>
    </section>
    <section class="nas-target-card">
    <div class="section-card-head"><h3 class="title">${sprite('users')} ${escapeHtml(T('targets.sessions_title'))}</h3> <tf-chip size="sm" status="neutral" data-f="sessions-chip"></tf-chip></div>
    <div data-part="sessions" ${SLOT}></div>
    <div data-part="rdma-peers" data-testid="rdma-peers"></div>
    <div data-part="reset-note" ${SLOT}></div>
    </section>
    <section class="nas-target-card">
    <div class="section-card-head"><h3 class="title">${sprite('shield')} ${escapeHtml(T('targets.initiators'))}</h3><span data-part="open-all" ${SLOT}></span></div>
    <tf-table id="nas-td-hosts" empty-message="${escapeAttr(T('targets.no_initiators'))}">${hostColumns}</tf-table>
    <div data-part="open-blocked" ${SLOT}></div>
    <div data-part="open-all-reason" ${SLOT}></div>
    ${admin ? `<details><summary>${escapeHtml(T('targets.edit_initiators'))}</summary>
      <tf-input id="nas-td-initiators" multiline rows="3" spellcheck="false" hint="${escapeAttr(T('targets.initiators_hint'))}"></tf-input>
      </details><p class="muted" data-testid="initiators-draft-hint">${escapeHtml(T('targets.initiators_draft'))}</p>` : ''}
    <div id="nas-td-shared"></div>
    ${warningHtml('info', T('targets.allowlist_note'))}
    ${nvmet ? `<div class="wizard-warning" data-testid="nvmet-remove-note">${sprite('alert')}<div>${escapeHtml(T('targets.nvmet_remove_keeps_connection'))}</div></div>` : ''}
    </section>
    <section class="nas-target-card">
    <div class="section-card-head"><h3 class="title">${sprite('lock')} ${escapeHtml(T('targets.col_auth'))}</h3><span data-part="auth-chip" ${SLOT}></span></div>
    <div class="stat-rows"><div class="sr"><span class="k">${escapeHtml(T('targets.col_auth'))}</span><span class="v"><span data-f="auth-method"></span><span data-part="auth-user" ${SLOT}></span></span></div></div>
    <div class="nas-target-grid"><div class="stat-rows" data-part="auth-a"></div><div class="stat-rows" data-part="auth-b"></div></div>
    <p class="muted">${escapeHtml(T('targets.auth_stored_note'))}</p>
    </section>
    ${warningHtml('danger', T('targets.raw_disk_note'))}
    <section class="nas-target-card">
    <div class="section-card-head"><h3 class="title">${sprite('terminal')} ${escapeHtml(T('targets.config_preview'))}</h3></div><p class="muted">${escapeHtml(T('targets.config_preview_hint'))}</p>
    <pre class="cmd" id="nas-td-preview"></pre>
    </section>
    ${admin ? `<section class="nas-target-card nas-target-danger">
      <h3 class="title" data-f="delete-title"></h3>
      <p data-f="delete-keep"></p>
      <div><tf-button variant="danger" icon="trash" data-act="delete">${escapeHtml(T('targets.delete'))}</tf-button></div>
    </section>` : ''}
  </div>`;
}

function targetFooterHtml(admin) {
  return `<div slot="footer">
    ${admin ? `<tf-button variant="ghost" icon="pause" data-act="pause" label="${escapeAttr(T('targets.pause'))}"></tf-button>` : ''}
    <span class="spacer"></span>
    ${admin ? `<tf-button variant="secondary" icon="edit" data-act="edit">${escapeHtml(T('targets.edit'))}</tf-button>
    <tf-button variant="primary" icon="check" data-act="save">${escapeHtml(T('targets.save'))}</tf-button>` : ''}
  </div>`;
}

function driftBannerHtml(admin) {
  return `<div class="wizard-warning danger" data-testid="portal-drift-banner">${sprite('alert')}<div>
    <b>${escapeHtml(T('targets.portal_drift_title'))}</b>
    <p>${escapeHtml(T('targets.portal_drift_note'))}</p>
    <div data-part="drift-detail" ${SLOT}></div>
    <div class="row">
      ${admin ? `<tf-button variant="primary" icon="globe" data-act="repick-portal">${escapeHtml(T('targets.portal_repick'))}</tf-button>` : ''}
      <tf-button variant="secondary" icon="refresh" data-act="refresh">${escapeHtml(T('targets.portal_refresh'))}</tf-button>
    </div>
  </div></div>`;
}

function interfacesSectionHtml() {
  return `<div class="stack">
    <div class="section-card-head"><h3 class="title">${sprite('globe')} ${escapeHtml(T('targets.portal_available'))}</h3></div>
    <p class="muted">${escapeHtml(T('targets.portal_available_note'))}</p>
    <tf-table id="nas-td-interfaces">
      <tf-column key="address" label="${escapeAttr(T('targets.portal_address'))}"></tf-column>
      <tf-column key="interface" label="${escapeAttr(T('wizard_target.portal_label'))}"></tf-column>
      <tf-column key="network" label="${escapeAttr(T('targets.portal_network'))}"></tf-column>
    </tf-table>
  </div>`;
}

/**
 * The lines of NVMe-oF over RDMA connections ("49 połączeń RDMA z
 * 192.168.11.21"), or what stands in for them: none, a port other targets
 * share (whose connections are whose is not in the kernel's table), not
 * measured. Nothing at all where the node had nothing to say (`''`, and any
 * state this build does not know). Keyed by portal and peer; only the count
 * text moves.
 */
export function rdmaPeerLines(peers, peersState) {
  const list = Array.isArray(peers) ? peers : [];
  if (peersState === 'measured') {
    if (!list.length) return [{ key: 'none', text: T('targets.rdma_peers_none') }];
    return list.map((p) => ({ key: `peer:${p.address}:${p.port}:${p.peer}`, text: T('targets.rdma_peer', { n: Number(p.connections) || 0, peer: p.peer }) }));
  }
  if (peersState === 'shared_port') return [{ key: 'shared', text: T('targets.rdma_peers_shared') }];
  if (peersState === 'unknown') return [{ key: 'unknown', text: T('targets.rdma_peers_unknown') }];
  return [];
}

function paintRdmaPeers(host, peers, peersState) {
  if (!host) return;
  const lines = rdmaPeerLines(peers, peersState);
  patchKeyedList(host, lines.length ? [
    { key: 'title', html: `<p class="text-xs text-3">${escapeHtml(T('targets.rdma_peers_title'))}</p>` },
    ...lines.map((l) => ({ key: l.key, html: '<p class="muted" data-testid="rdma-peer"></p>' })),
  ] : []);
  lines.forEach((l, i) => setText(host.children[i + 1], l.text));
}

// Label/value rows keyed by what they name: a row is built when it first
// appears (its label is part of its key's meaning) and afterwards only its
// value text is written, and only when it changed.
function paintValueRows(host, specs) {
  if (!host) return;
  patchKeyedList(host, specs.map((s) => ({
    key: s.key,
    html: `<div class="sr"><span class="k">${escapeHtml(s.label)}</span><span class="v${s.mono ? ' mono' : ''}${s.muted ? ' text-3' : ''}"${s.testid ? ` data-testid="${escapeAttr(s.testid)}"` : ''}></span></div>`,
  })));
  specs.forEach((s, i) => setText(host.children[i]?.querySelector('.v'), s.value));
}

// ---------------------------------------------------------------------------
// "Opis" and "Rozłącz" (n19, MAJOR 27)
// ---------------------------------------------------------------------------

/** The node's limit for one "Opis" (`targets::DESCRIPTION_MAX_CHARS`). */
export const DESCRIPTION_MAX = 80;

/**
 * A small window with a body, Cancel and one confirm button. `onConfirm`
 * may throw (the window stays with the error worded) or answer `false`
 * (nothing ran, the window stays as it was).
 */
function openSmallDialog({ title, icon, bodyHtml, confirmLabel, confirmIcon, danger = false, wire = null, onConfirm }) {
  const win = document.createElement('tf-window');
  win.className = NAS_DIALOG.className;
  win.setAttribute('title', title);
  win.setAttribute('icon', icon);
  win.setAttribute('buttons', 'close');
  win.setAttribute('draggable', '');
  win.setAttribute('width', '520');
  win.setAttribute('min-width', '420');
  win.setAttribute('initial-x', 'center');
  win.setAttribute('initial-y', 'center');
  win.innerHTML = `<div slot="body" class="stack">${bodyHtml}<div class="num-err" data-part="dialog-error" hidden></div></div>
    <div slot="footer">
      <tf-button variant="ghost" data-action="cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <span class="spacer" style="flex:1"></span>
      <tf-button variant="${danger ? 'danger' : 'primary'}" icon="${escapeAttr(confirmIcon)}" data-action="confirm">${escapeHtml(confirmLabel)}</tf-button>
    </div>`;
  document.body.appendChild(win);
  let busy = false;
  win.addEventListener('close-request', (e) => { if (busy) e.preventDefault(); });
  const confirm = async () => {
    if (busy) return;
    busy = true;
    win.querySelector('[data-action="confirm"]').setAttribute('disabled', '');
    try {
      const outcome = await onConfirm(win);
      busy = false;
      win.querySelector('[data-action="confirm"]').removeAttribute('disabled');
      if (outcome !== false) win.close(true);
    } catch (err) {
      busy = false;
      win.querySelector('[data-action="confirm"]').removeAttribute('disabled');
      const el = win.querySelector('[data-part="dialog-error"]');
      el.textContent = errMessage(err);
      el.hidden = false;
    }
  };
  win.querySelector('[data-action="cancel"]').addEventListener('click', () => { if (!busy) win.close(true); });
  win.querySelector('[data-action="confirm"]').addEventListener('click', confirm);
  if (wire) wire(win);
  return win;
}

/**
 * The words of a closing, per protocol (critic wave 14 R2-FIX-1): on iSCSI
 * the removed clients' ACLs go and their sessions drop with them (measured);
 * on NVMe-oF only the host link goes and a CONNECTED host keeps full access
 * until it reconnects - the `_nvmet` sentence says so and names the way to
 * cut it off now (stop the target).
 */
const CLOSING_KEYS = {
  warning: { iscsi: 'targets.allowlist_last_warning', nvmet: 'targets.allowlist_last_warning_nvmet' },
  confirm: { iscsi: 'targets.close_all_text', nvmet: 'targets.close_all_text_nvmet' },
};
export const closingKey = (kind, target) => CLOSING_KEYS[kind][target?.protocol === 'nvmet' ? 'nvmet' : 'iscsi'];

/**
 * The confirmation of an allowlist emptied in the editor (owner decision
 * 2026-09-29): the target stays allowlisted and CLOSES - nobody logs in, and
 * the removed clients' sessions are dropped. Resolves `true` to go on.
 */
export function confirmClosing(target) {
  return new Promise((resolve) => {
    let decided = false;
    const win = openSmallDialog({
      title: T('targets.close_all_title', { name: target.name }),
      icon: 'lock',
      bodyHtml: warningHtml('danger', T(closingKey('confirm', target))),
      confirmLabel: T('targets.close_all_confirm'),
      confirmIcon: 'lock',
      danger: true,
      onConfirm: () => { decided = true; resolve(true); return true; },
    });
    win.classList.add('nas-target-close');
    // However it goes away (Cancel, the header's close, Escape), an
    // undecided window means "no".
    win.addEventListener('closed', () => { if (!decided) resolve(false); });
  });
}

/**
 * "Edytuj opis": the admin's own words for one initiator (§4.1: trimmed, at
 * most 80 characters, no control characters). A draft until "Zapisz", like
 * every other change of the list.
 */
export function openDescriptionDialog(identity, current, onSave) {
  return openSmallDialog({
    title: T('targets.description_title'),
    icon: 'edit',
    bodyHtml: `<p class="mono">${hostIdentityHtml(identity)}</p>
      <tf-input id="nas-td-description" maxlength="${DESCRIPTION_MAX}" label="${escapeAttr(T('targets.col_description'))}" value="${escapeAttr(current)}" hint="${escapeAttr(T('targets.description_hint', { n: DESCRIPTION_MAX }))}"></tf-input>`,
    confirmLabel: T('targets.description_apply'),
    confirmIcon: 'check',
    onConfirm: (win) => {
      // Control characters (a pasted newline, a tab) are what the node
      // refuses; they are folded to spaces here instead of failing the save.
      const text = String(win.querySelector('#nas-td-description').value || '').replace(/[\u0000-\u001f\u007f]+/g, ' ').trim();
      if ([...text].length > DESCRIPTION_MAX) throw new Error('refusal:target_description_too_long');
      onSave(text);
      return true;
    },
  });
}

/**
 * n19 "Rozłącz" for one allowlisted iSCSI initiator (MAJOR 27 §L.7): a
 * session RESET - the client logs back in within about 2 s and keeps its
 * access - or, with "i usuń z listy dozwolonych", a revoke that keeps it out.
 * The texts are the measured behaviour. Revoking the only entry CLOSES the
 * target to everybody (owner decision 2026-09-29), and the window says so
 * when the box is checked. The window names the
 * initiator as the screen shows it; no session id exists to be shown.
 */
export function openDisconnectDialog(screen, target, identity, onDone, isCurrent) {
  // The only entry may be revoked (owner decision 2026-09-29): the target
  // then CLOSES to everybody, and the checked box says so.
  const only = (target.initiators || []).length <= 1;
  const bodyHtml = `
    <p>${escapeHtml(T('targets.disconnect_lead'))} <span class="mono">${hostIdentityHtml(identity)}</span></p>
    <div data-part="disconnect-text">${warningHtml('info', T('targets.disconnect_reset_text'))}</div>
    <tf-checkbox id="nas-td-revoke" label="${escapeAttr(T('targets.disconnect_revoke_label'))}"></tf-checkbox>`;
  let revoke = false;
  return openSmallDialog({
    title: T('targets.disconnect_title'),
    icon: 'power',
    bodyHtml,
    confirmLabel: T('targets.disconnect_confirm'),
    confirmIcon: 'power',
    danger: true,
    wire: (win) => {
      win.querySelector('#nas-td-revoke')?.addEventListener('change', (e) => {
        revoke = Boolean(e.detail?.checked ?? e.target.checked);
        patchHtml(win.querySelector('[data-part="disconnect-text"]'), revoke
          ? warningHtml('danger', T('targets.disconnect_revoke_text')) + (only ? warningHtml('danger', T('targets.disconnect_revoke_last_text')) : '')
          : warningHtml('info', T('targets.disconnect_reset_text')));
      });
    },
    onConfirm: async () => {
      const res = await screen.withSudo((sudoPassword) => screen.nas('tentaNasTargetSessionResetRequest', {
        targetId: target.targetId,
        initiator: identity,
        revoke,
        sudoPassword,
      }, { timeoutMs: ADMIN_TIMEOUT_MS }), T('targets.disconnect_title'), isCurrent);
      if (res === null) return false;
      followResponse(screen, res, onDone, T('targets.disconnect_done'));
      return true;
    },
  });
}

// ---------------------------------------------------------------------------
// "Otwórz dla wszystkich" (wave 14, owner decision 2026-09-29)
// ---------------------------------------------------------------------------

/**
 * The one deliberate road from an allowlisted target to an OPEN one, retyped
 * like the delete (N19c's pattern: warning, what goes, what does not). Every
 * client that reaches the portal may log in afterwards - with the target's
 * CHAP when it has one, with nothing at all when it has none, which is the
 * loudest line of the window.
 */
export function openTargetOpenDialog(screen, target, onDone, isCurrent) {
  const listed = (target.initiators || []).length;
  // Every portal the target answers on, not only the first.
  const where = [...new Set((target.portals || []).map((p) => `${p.address}:${p.port}`))].join(', ') || '-';
  const unauthenticated = (target.auth?.method || 'none') === 'none';
  const bodyHtml = `
    ${warningHtml('danger', T(unauthenticated ? 'targets.open_all_warning_no_auth' : 'targets.open_all_warning', { portal: where }))}
    <ul class="loss-list">
      ${listed ? `<li class="ll bad">${sprite('x')}<span>${escapeHtml(T('targets.open_all_loss_allowlist', { n: listed }))}</span></li>` : ''}
      <li class="ll bad">${sprite('x')}<span>${escapeHtml(T('targets.open_all_loss_stale'))}</span></li>
      <li class="ll good">${sprite('check')}<span>${escapeHtml(T('targets.open_all_keep_sessions'))}</span></li>
      ${unauthenticated ? '' : `<li class="ll good">${sprite('check')}<span>${escapeHtml(T('targets.open_all_keep_auth'))}</span></li>`}
    </ul>
    <div class="explain-box mt-md">${escapeHtml(T('targets.open_all_back'))}</div>`;
  const win = openRetypeDialog({
    ...NAS_DIALOG,
    title: T('targets.open_all_title', { name: target.name }),
    icon: 'unlock',
    name: target.name,
    retypeLabel: nasRetypeLabel(target.name),
    bodyHtml,
    confirmLabel: T('targets.open_all'),
    confirmIcon: 'unlock',
    onConfirm: async () => {
      const res = await screen.withSudo((sudoPassword) => screen.nas('tentaNasTargetOpenRequest', { targetId: target.targetId, confirmName: target.name, expectedUpdatedAt: target.updatedAt || '', sudoPassword }, { timeoutMs: ADMIN_TIMEOUT_MS }), T('targets.open_all_title', { name: target.name }), isCurrent);
      if (res === null) return false;
      followResponse(screen, res, onDone, T('targets.open_all_done', { name: target.name }));
      return true;
    },
  });
  win.classList.add('nas-target-open');
  return win;
}

// ---------------------------------------------------------------------------
// Delete
// ---------------------------------------------------------------------------

/**
 * Deleting a target takes the export out of the kernel; the zvol and its data
 * stay. Retype-gated, and the node may still park it for a second admin - the
 * blast radius is a client losing a disk mid-write.
 */
export function openTargetDeleteDialog(screen, target, onDone, isCurrent) {
  const lun = (target.luns || [])[0];
  const bodyHtml = `
    ${warningHtml('danger', T('targets.delete_warning', { name: target.name }))}
    <ul class="loss-list">
      <li class="ll bad">${sprite('x')}<span>${escapeHtml(T('targets.delete_loss_export', { proto: protocolLabel(target.protocol) }))}</span></li>
      <li class="ll bad">${sprite('x')}<span>${escapeHtml(T('targets.delete_loss_record'))} <span class="mono">${escapeHtml(target.wwn)}</span></span></li>
      ${(target.initiators || []).length ? `<li class="ll bad">${sprite('x')}<span>${escapeHtml(T('targets.delete_loss_allowlist', { n: target.initiators.length }))}</span></li>` : ''}
      <li class="ll bad">${sprite('x')}<span>${escapeHtml(T('targets.delete_loss_auth'))}</span></li>
      ${target.sessions ? `<li class="ll bad">${sprite('x')}<span>${escapeHtml(T('targets.delete_loss_sessions', { n: target.sessions }))}</span></li>` : ''}
      ${target.sessionsKnown !== true ? `<li class="ll bad">${sprite('alert')}<span>${escapeHtml(T('targets.delete_loss_sessions_unknown'))}</span></li>` : ''}
      <li class="ll good">${sprite('check')}<span>${escapeHtml(T('targets.delete_keep_volume', { source: lun ? lun.source : '-' }))}</span></li>
    </ul>
    <div class="explain-box mt-md"><b>${escapeHtml(T('targets.delete_keep_volume', { source: lun ? lun.source : '-' }))}</b> ${escapeHtml(T('targets.delete_keep_snapshots'))}</div>`;
  const win = openRetypeDialog({
    ...NAS_DIALOG,
    title: T('targets.delete_title', { name: target.name }),
    icon: 'trash',
    name: target.name,
    retypeLabel: nasRetypeLabel(target.name),
    bodyHtml,
    confirmLabel: T('targets.delete'),
    onConfirm: async () => {
      const res = await screen.withSudo((sudoPassword) => screen.nas('tentaNasTargetDeleteRequest', { targetId: target.targetId, confirmName: target.name, sudoPassword }, { timeoutMs: ADMIN_TIMEOUT_MS }), T('targets.delete_title', { name: target.name }), isCurrent);
      if (res === null) return false;
      followResponse(screen, res, onDone, T('targets.deleted_done', { name: target.name }));
      return true;
    },
  });
  win.classList.add('nas-target-delete');
  return win;
}
