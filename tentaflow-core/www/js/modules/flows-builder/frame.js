// ===== File: flows-builder/frame.js - the frame of Flow Builder: its three sections, the side panel, the details, the bottom bar =====
//
// The lists and the editor stand in one frame (`css/org-structure-screen.css`),
// so moving between them moves nothing on the screen. The frame knows what is
// open and how much room there is; what is drawn inside belongs to the screens.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { sidebarShell } from '/js/lib/sidebar-shell.js';
import { button, followSheet, icon, isPhone } from '/js/lib/workspace.js';
import '/js/components/tf-tabs.js';

export const SECTIONS = {
  flow: { icon: 'graph', label: () => I18n.t('flows.section_flows') },
  bpmn: { icon: 'workflow', label: () => I18n.t('flows.section_processes') },
  sla: { icon: 'gauge', label: () => I18n.t('flows.section_sla') },
};
// Under this width the side panel is a drawer over the diagram and the details cover it.
const DRAWER_UNDER = 900;

const sectionTabs = (section) => `<tf-tabs class="fb-sections" variant="underline" value="${section}" aria-label="${escapeAttr(I18n.t('flows.screen_title'))}">`
  + `${Object.entries(SECTIONS).map(([id, { icon: sprite, label }]) => `<tf-tab id="${id}" icon="${sprite}" label="${escapeAttr(label())}"></tf-tab>`).join('')}</tf-tabs>`;

/** The frame as markup. An editor has details and a bottom bar; a list has neither. */
export function frameHtml({ section, editor = false, side = '', tools = '', under = '', body = '' }) {
  return `<div class="os-shell fb-shell${editor ? ' is-editor' : ''}" data-role="shell" data-section="${section}" data-side="closed" data-panel="closed"${editor ? ' data-dock' : ''}>
    <aside class="os-side ${editor ? 'fb-library' : 'fb-side'}" id="fb-side" data-role="${editor ? 'palette' : 'side'}">${side}</aside>
    <div class="os-scrim" data-act="close-panels"></div>
    <section class="os-work">
      <header class="os-title">${button('nav', I18n.t('flows.app_menu'), { variant: 'ghost', icon: 'list', only: 'icon' })}${button('side-toggle', I18n.t('flows.panel_side'), { variant: 'ghost', icon: 'panel-left', only: 'icon' })}
        <b class="fb-screen-name">${escapeHtml(I18n.t('flows.screen_title'))}</b>${sectionTabs(section)}<span class="tf-toolbar-spacer"></span>
        ${editor ? button('panel-toggle', I18n.t('flows.panel_details'), { variant: 'ghost', icon: 'panel-right', only: 'icon' }) : ''}</header>
      <div class="os-tools tf-toolbar" data-role="tools">${tools}</div>
      ${under}
      <div class="os-body" data-role="body">${body}</div>
    </section>
    ${editor ? '<aside class="os-panel" data-role="config"></aside><nav class="os-dock" data-role="dock"></nav>' : ''}
  </div>`;
}

export class BuilderFrame {
  /**
   * `sideRests` says whether the side panel is worth its place on a wide screen, `onLayout` is told after every
   * change of what is open, `acts` are the named actions of the screen: `(element, id) => {}`.
   */
  constructor(root, { sideRests = () => true, onLayout = () => {}, acts = {} } = {}) {
    this.root = root;
    this.sideRests = sideRests;
    this.onLayout = onLayout;
    this.editor = root.classList.contains('is-editor');
    this.acts = {
      nav: () => document.getElementById('mobile-menu-btn')?.click(),
      'side-toggle': () => this.openSide(!this.sideOpen),
      'panel-toggle': () => this.openPanel(!this.panelOpen),
      'close-panels': () => this.openSide(false),
      'dock-chart': () => { this.openSide(false); this.openPanel(false); },
      'dock-side': () => { this.openPanel(false); this.openSide(!this.sideOpen); },
      'dock-panel': () => { const open = this.sideOpen || !this.panelOpen; this.openSide(false); this.openPanel(open); },
      ...acts,
    };
    root.addEventListener('click', (event) => {
      const target = event.target.closest('[data-act]');
      if (!target || target.hasAttribute('disabled') || !root.contains(target)) return;
      this.acts[target.dataset.act]?.(target, target.dataset.id ?? '');
    });
    const tabs = root.querySelector('.fb-sections');
    // In the editor the marked tab stands for the list the diagram was opened from, so choosing it leads back there.
    tabs.provisional = this.editor;
    tabs.addEventListener('change', async (event) => {
      if (event.target !== tabs) return;
      const { section } = root.dataset;
      if (event.detail.value === section && !this.editor) return;
      // The screen may refuse to be left; the tab then goes back to where it stands.
      if (await Router.navigate('flows', { tab: event.detail.value })) return;
      tabs.setAttribute('value', section);
      tabs.provisional = this.editor;
    });
    const panel = root.querySelector('.os-panel');
    if (panel) followSheet(panel, root, () => this.openPanel(false));
    this.arrange();
    let wasNarrow = this.narrow;
    this.resize = new ResizeObserver(() => {
      if (this.narrow === wasNarrow) return;
      wasNarrow = this.narrow;
      this.arrange();
    });
    this.resize.observe(root);
    // The diagram gets the room of the menu of the app; the lists leave it as it is.
    sidebarShell.setOverride(this.editor ? true : null);
  }

  get narrow() { return this.root.clientWidth < DRAWER_UNDER; }

  get sideOpen() { return this.root.dataset.side === 'open'; }

  get panelOpen() { return this.root.dataset.panel === 'open'; }

  /** Both panels stand beside the diagram where there is room and are called up where there is not. */
  arrange() {
    this.root.toggleAttribute('data-drawer', this.narrow);
    this.root.dataset.side = !this.narrow && this.sideRests() ? 'open' : 'closed';
    this.root.dataset.panel = this.editor && !this.narrow ? 'open' : 'closed';
    this.onLayout();
  }

  openSide(open) {
    if (open === this.sideOpen) return;
    this.root.dataset.side = open ? 'open' : 'closed';
    this.onLayout();
  }

  openPanel(open) {
    if (!this.editor || open === this.panelOpen) return;
    this.root.dataset.panel = open ? 'open' : 'closed';
    if (!open) delete this.root.dataset.tall;
    this.onLayout();
  }

  /** The height the sheet of a phone takes from the bottom of the diagram. */
  inset() {
    if (!isPhone() || !this.panelOpen) return 0;
    const sheet = this.root.querySelector('.os-panel').getBoundingClientRect();
    return sheet.width >= this.root.clientWidth - 1 ? sheet.height : 0;
  }

  /** The bottom bar of a phone: the diagram, what can be added and the settings, then undo and redo. */
  drawDock({ side, sideIcon = 'plus', panel, panelIcon = 'sliders', adds = true, tools = [] }) {
    const tab = (act, label, sprite, on, disabled = false) => `<tf-button variant="ghost" icon="${sprite}" icon-position="top" data-act="${act}" aria-pressed="${on}"${disabled ? ' disabled' : ''}>${escapeHtml(label)}</tf-button>`;
    const html = tab('dock-chart', I18n.t('flows.dock_diagram'), SECTIONS[this.root.dataset.section].icon, !this.sideOpen && !this.panelOpen)
      + tab('dock-side', side, sideIcon, this.sideOpen, !adds) + tab('dock-panel', panel, panelIcon, this.panelOpen && !this.sideOpen)
      + (tools.length ? `<i></i>${tools.map(({ act, label, icon: sprite, disabled }) => `<tf-button variant="ghost" icon="${sprite}" data-act="${act}" data-only aria-label="${escapeAttr(label)}"${disabled ? ' disabled' : ''}></tf-button>`).join('')}` : '');
    const dock = this.root.querySelector('.os-dock');
    if (dock.drawn === html) return;
    dock.innerHTML = html;
    dock.drawn = html;
  }

  destroy() {
    this.resize.disconnect();
    sidebarShell.setOverride(null);
  }
}

/** A row of the side list: where it leads, with a count at its end. */
export const sideRow = (act, id, sprite, label, { active = false, count = null, warn = false } = {}) => `<tf-button variant="ghost" class="fb-side-row${active ? ' is-on' : ''}" data-act="${act}" data-id="${escapeAttr(id)}"${active ? ' aria-pressed="true"' : ''} title="${escapeAttr(label)}">${icon(sprite)}<span>${escapeHtml(label)}</span>${count ? `<em${warn ? ' class="is-warn"' : ''}>${count}</em>` : ''}</tf-button>`;
