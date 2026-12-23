// =============================================================================
// File: modules/org-structure/present.js
// Description: The presentation of the structure: only the chart on the whole
//   screen, first the company, then branch after branch.
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { button } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';

export class Presentation {
  /** `ended()` is called once the chart is back in its place. */
  constructor(app, { shell, bar, chart, ended }) {
    Object.assign(this, { app, shell, bar, chart, ended });
    this.at = 0;
    const { structure: s, options } = app;
    this.steps = [null, ...s.rootUnits.flatMap((id) => s.unit(id).childIds)];
    this.kept = { mode: options.mode, minimap: options.minimap, collapsed: new Set(options.collapsed) };
    Object.assign(options, { mode: 'units', minimap: false, focus: null });
    options.collapsed.clear();
    app.selection = null;
    app.multi.clear();
    document.body.classList.add('os-presenting');
    this.onKey = (e) => this.key(e);
    this.onFullscreen = () => { if (!document.fullscreenElement) this.end(); else this.fitSoon(); };
    document.addEventListener('keydown', this.onKey, true);
    document.addEventListener('fullscreenchange', this.onFullscreen);
    // Where the browser has no full screen (a phone) the page itself is given to the chart.
    document.documentElement.requestFullscreen?.().catch(() => {});
    this.step(0);
  }

  key(e) {
    const by = { ArrowRight: 1, PageDown: 1, ' ': 1, ArrowLeft: -1, PageUp: -1 }[e.key];
    if (!by && e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    if (by) this.step(by);
    else this.end();
  }

  step(by) {
    this.at = Math.max(0, Math.min(this.steps.length - 1, this.at + by));
    const s = this.app.structure;
    const unit = s.unit(this.steps[this.at]);
    const head = unit?.headId && s.holder(unit.headId)?.name;
    const name = unit?.name ?? (s.rootUnits.length === 1 ? s.unit(s.rootUnits[0]).name : et('whole_company'));
    const place = et('present_step', { at: this.at + 1, count: this.steps.length });
    this.bar.hidden = false;
    this.bar.innerHTML = `${button('present-back', et('back'), { variant: 'ghost', icon: 'arrow-left', only: 'icon', disabled: !this.at })}`
      + `<span><b>${escapeHtml(name)}</b><small>${escapeHtml(head ? `${place} · ${head}` : place)}</small></span>`
      + `${button('present-next', et('next'), { variant: 'ghost', icon: 'arrow-right', only: 'icon', disabled: this.at === this.steps.length - 1 })}${button('present-end', et('present_end'))}`;
    this.app.path = unit ? s.subtree(unit.id) : [];
    this.fitSoon();
  }

  fitSoon() {
    const ids = this.app.path;
    requestAnimationFrame(() => { if (!this.over) this.chart.fit(ids.length ? ids : null, { smooth: true, max: 1.5, pad: 60 }); });
  }

  end() {
    if (this.over) return;
    this.over = true;
    document.removeEventListener('keydown', this.onKey, true);
    document.removeEventListener('fullscreenchange', this.onFullscreen);
    document.body.classList.remove('os-presenting');
    if (document.fullscreenElement) document.exitFullscreen();
    const { options } = this.app;
    Object.assign(options, { mode: this.kept.mode, minimap: this.kept.minimap });
    this.kept.collapsed.forEach((id) => options.collapsed.add(id));
    this.app.path = [];
    this.bar.hidden = true;
    this.ended();
  }
}
