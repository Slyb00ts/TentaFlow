// =============================================================================
// File: modules/org-structure/app.js
// Description: The state of the structure screen and everything that can be done
//   on it. The chart, the side panel, the details and the windows draw what is
//   here and call the methods below; none of them changes the structure itself.
//
//   What is shown is always one `Structure`: today's, the one of a chosen day,
//   the preview of the draft being edited or of a planned reorganization.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { sidebarShell } from '/js/lib/sidebar-shell.js';
import { TfToast } from '/js/components/tf-toast.js';
import { openConfirmWindow } from '/js/lib/actions/index.js';
import { createDraft, storedDraft } from '/js/modules/org-structure/edit-draft.js';
import {
  assignPerson, createPosition, createUnit, codeFor, moveUnit, roleFor, setHead, setOrder, shareLeft, tempId, updatePosition, updateUnit,
} from '/js/modules/org-structure/edit-ops.js';
import { diffStructures } from '/js/modules/org-structure/diff.js';
import { getChangeSet, previewChangeSet, saveChangeSet, submitChangeSet } from '/js/modules/org-structure/history-api.js';
import { writeErrorText } from '/js/modules/org-structure/write.js';
import { defaultTypes, typeBelow } from '/js/modules/org-structure/outline.js';
import { createPhotos } from '/js/modules/org-structure/photos.js';
import { fold, Structure } from '/js/modules/org-structure/structure.js';
import { et } from '/js/modules/org-structure/texts.js';
import { userIdText } from '/js/modules/org-structure/user-id.js';
import { dropVerdict } from '/js/modules/org-structure/verdict.js';

const PREFERENCES = 'tentaflow_org_chart';
const send = (name, payload) => ApiBinary.one(name, payload);

function storedPreferences() {
  try {
    return JSON.parse(localStorage.getItem(PREFERENCES)) ?? {};
  } catch {
    return {};
  }
}

/** Role catalog entries as `{ id, name }` in the interface language. */
function rolesIn(language, list) {
  return list.map((role) => {
    const names = role.nameTranslations ?? [];
    return { id: String(role.id), name: (names.find((x) => x[0] === language) ?? names[0])?.[1] ?? role.slug };
  }).sort((a, b) => a.name.localeCompare(b.name, language));
}

export class OrgApp {
  /** @param {{ redraw: (what?: string) => void, chart: () => HTMLElement, panels: object }} screen the parts that draw */
  constructor(screen) {
    this.screen = screen;
    const kept = storedPreferences();
    this.options = {
      mode: kept.mode === 'people' ? 'people' : 'units', horizontal: Boolean(kept.horizontal), detail: kept.detail ?? 'auto',
      functional: Boolean(kept.functional), minimap: kept.minimap !== false,
      collapsed: new Set(), expanded: new Set(), peek: new Set(), focus: null, edit: false, inline: null,
    };
    this.view = 'chart';
    this.selection = null;
    this.multi = new Set();
    this.hits = new Set();
    this.path = [];
    this.changed = new Set();
    this.changes = [];
    this.draft = null;
    this.preview = null;
    this.past = null;
    this.stored = null;
    this.live = null;
    this.accounts = [];
    this.roles = [];
    this.absent = [];
    this.waiting = 0;
    this.plans = [];
    // Planned departures, and people who are gone and still hold work.
    this.departures = [];
    this.gone = [];
    this.soleAdmin = false;
    this.photos = createPhotos({ send, loaded: () => this.screen.redraw('photos') });
  }

  // ---- data -------------------------------------------------------------------------------------

  get isAdmin() { return Boolean(this.live?.myPermissions.includes('org.admin')); }

  get today() { return this.live.view.at; }

  /** The day the shown structure belongs to. */
  get day() { return this.structure.at; }

  get editing() { return Boolean(this.draft); }

  async load() {
    const [me, members] = await Promise.all([
      ApiBinary.one('authMeRequest'), send('orgMemberListRequest', {}), this.readLive(),
      this.readRoles().catch(() => {}),
    ]);
    this.me = userIdText(me.userId);
    this.accounts = (members.members ?? []).map((m) => ({ key: `user:${m.userId}`, id: String(m.userId), name: m.displayName || '-', email: m.email ?? '' }));
    if (this.isAdmin) {
      this.stored = await storedDraft(send).catch(() => null);
      await this.readWaiting();
    }
    this.rebuild();
  }

  async readLive() {
    const [body, availability] = await Promise.all([send('orgStructureRequest', {}), send('orgAvailabilityRequest', {}).catch(() => null)]);
    this.live = { view: body.view, unitTypes: body.unitTypes ?? [], myPermissions: body.myPermissions ?? [] };
    this.absent = availability?.absentUserIds ?? [];
    this.deputies = availability?.deputies ?? [];
    this.photos.know(body.photos);
  }

  /** The roles a position can have. */
  async readRoles() {
    this.roles = rolesIn(I18n.getLanguage(), (await ApiBinary.action('roleCatalogListRequest', { isActive: true })).roles);
  }

  /** What waits for an administrator: planned changes, and the work of people who leave. */
  async readWaiting() {
    this.readDepartures();
    const body = await send('orgChangeSetListRequest', {}).catch(() => null);
    this.plans = body?.items ?? [];
    this.waiting = this.plans.filter((x) => x.state === 'pending').length;
    this.soleAdmin = Boolean(body?.soleAdmin);
  }

  /** Goes through the projects of everybody who left, so nothing waits for it. */
  async readDepartures() {
    const body = await send('orgHandoverPendingRequest', {}).catch(() => null);
    if (!body) return;
    this.departures = body.departures ?? [];
    this.gone = body.people ?? [];
    this.screen.redraw('departures');
  }

  /** The planned departure of a person, or undefined. */
  departureOf(key) { return this.departures.find((x) => `user:${x.userId}` === key); }

  /** Reads today's structure again; somebody else may have changed it, or a write of this screen has. */
  async reload() {
    const before = JSON.stringify(this.live.view);
    await this.readLive();
    if (this.isAdmin) await this.readWaiting();
    if (this.draft && JSON.stringify(this.live.view) !== before) await this.draft.refresh();
    this.rebuild();
    this.screen.redraw();
  }

  structureFrom(view, types = this.live.unitTypes) {
    // Who is away is known for today only; another day would show today's absences as its own.
    const absent = view.at === this.today || this.draft ? this.absent : [];
    return new Structure(view, { unitTypes: types, roles: this.roles, absent, me: this.me });
  }

  /** Unit types, with those the draft adds. */
  draftTypes() {
    const made = this.draft.ops.filter((op) => op.kind === 'unitTypeCreate').map((op) => ({ id: op.tempId, name: op.name, icon: op.icon, color: op.color }));
    return [...this.live.unitTypes, ...made];
  }

  /** Builds the shown structure and what differs from the one it is compared with. */
  rebuild() {
    this.liveStructure = this.structureFrom(this.live.view);
    if (this.preview) {
      this.structure = this.structureFrom(this.preview.after);
      this.base = this.structureFrom(this.preview.before);
    } else if (this.draft) {
      this.base = this.plan ? this.structureFrom(this.plan.view) : this.liveStructure;
      this.structure = this.draft.preview ? this.structureFrom(this.draft.preview, this.draftTypes()) : this.base;
    } else {
      this.structure = this.past ? this.structureFrom(this.past) : this.liveStructure;
      this.base = null;
    }
    const s = this.structure;
    this.changes = this.base ? diffStructures(this.base, s, et) : [];
    this.changed = new Set(this.changes.map((x) => x.id));
    this.options.edit = this.editing && !this.preview;
    if (this.selection && !this.exists(this.selection)) this.selection = null;
    for (const id of this.multi) if (!s.position(id)) this.multi.delete(id);
    if (this.options.focus && !s.unit(this.options.focus)) this.options.focus = null;
  }

  /** A person is selected only while they have no position; with one, the position is. */
  exists({ kind, id }) {
    if (kind === 'person') return !this.structure.person(id) && this.accounts.some((a) => a.key === id);
    return Boolean(kind === 'unit' ? this.structure.unit(id) : this.structure.position(id));
  }

  photo(key) { return this.photos.url(key); }

  /** Everybody a position can be given to: accounts first, then people without one who are in the structure. */
  people() {
    const s = this.structure;
    const note = (key) => (s.person(key)?.assignments ?? []).map((a) => `${s.position(a.positionId).name}, ${s.unit(s.position(a.positionId).unitId).name}`).join(' + ') || et('no_position');
    const external = [...s.people.values()].filter((p) => p.external).map((p) => ({ key: p.key, name: p.name }));
    return [...this.accounts, ...external].map((p) => ({ key: p.key, name: p.name, note: note(p.key), free: !s.person(p.key) }))
      .sort((a, b) => a.name.localeCompare(b.name, I18n.getLanguage()));
  }

  personName(key) { return this.structure.person(key)?.name ?? this.accounts.find((a) => a.key === key)?.name ?? et('vacancy'); }

  /** The address of an account, when the server shows it to the reader. */
  emailOf(key) { return this.accounts.find((a) => a.key === key)?.email ?? ''; }

  // ---- editing --------------------------------------------------------------------------------------

  /** Asks the server; what comes back is the answer's body. */
  send(name, payload) { return send(name, payload); }

  toast(message, tone = 'info', action = null) {
    return TfToast.show({ message, tone, duration: action ? 7000 : 4500, action });
  }

  fail(err) { this.toast(writeErrorText(err), 'danger'); }

  /** Starts the editor: with the draft left last time, or with a planned reorganization. */
  async startEdit(plan = null) {
    if (!this.isAdmin || this.draft) return;
    const kept = this.stored && (!plan || (plan.id && plan.id === this.stored.plan?.id)) ? this.stored : null;
    const info = kept ? kept.plan : plan?.effectiveDate && { id: plan.id, name: plan.name, note: plan.note, effectiveDate: plan.effectiveDate };
    // The day of a plan may have passed while its draft was waiting: then only a new day can be given to it.
    const day = info?.effectiveDate > this.today ? info.effectiveDate : this.today;
    this.preview = null;
    this.past = null;
    this.plan = info ? { ...info, view: day === this.today ? this.live.view : (await send('orgStructureRequest', { at: day })).view } : null;
    this.draft = createDraft({ send, day, plan: info });
    this.stored = null;
    this.multi.clear();
    sidebarShell.setOverride(true);
    const ops = kept?.ops ?? plan?.ops ?? [];
    if (ops.length) {
      const dropped = await this.draft.load(ops);
      if (dropped) this.toast(et('draft_dropped', { count: dropped }), 'warning');
    }
    this.rebuild();
    this.go('chart');
  }

  async endEdit({ keep = false } = {}) {
    const { draft } = this;
    if (keep && draft.ops.length) this.stored = { ops: draft.ops, plan: draft.plan };
    this.lastToast?.dismiss();
    this.draft = null;
    this.plan = null;
    this.options.inline = null;
    this.multi.clear();
    sidebarShell.setOverride(null);
    await draft.close({ keep });
    this.rebuild();
    this.screen.redraw();
    this.screen.fit();
  }

  /**
   * One change of the draft. `build(structure)` answers its operations; `select` is what to show afterwards.
   * A refusal of the structure is told in words and leaves the draft as it was; a window asks for it to be
   * thrown (`strict`), so that it stays open with the words in it.
   */
  async change(label, build, { select = null, inline = null, strict = false, fresh = false } = {}) {
    if (!this.isAdmin) return false;
    if (!this.draft) await this.startEdit();
    let done = false;
    try {
      done = await this.draft.change(label, () => {
        this.rebuild();
        return build(this.structure);
      }, { fresh });
    } catch (err) {
      if (strict) throw new Error(writeErrorText(err));
      this.fail(err);
    }
    if (done && select) this.selection = select;
    if (done && inline) this.options.inline = inline;
    this.afterChange();
    if (done) this.lastToast = this.toast(label, 'success', { label: et('undo'), onClick: (toast) => { toast.dismiss(); this.undo(); } });
    return done;
  }

  afterChange() {
    this.lastToast?.dismiss();
    this.lastToast = null;
    this.rebuild();
    this.screen.redraw();
    if (this.selection && this.view === 'chart') this.screen.chart().reveal(this.screen.chart().cardFor(this.selection));
  }

  async undo() {
    this.options.inline = null;
    await this.draft?.undo().catch((err) => this.fail(err));
    this.afterChange();
  }

  async redo() {
    await this.draft?.redo().catch((err) => this.fail(err));
    this.afterChange();
  }

  /** Saves the draft from today on. Throws the refusal, so the window stays open with it. */
  async saveNow() {
    try {
      await this.draft.save(this.today);
    } catch (err) {
      throw new Error(writeErrorText(err));
    }
    await this.readLive();
    await this.endEdit();
    this.toast(et('saved_now'), 'success');
  }

  /** Keeps the draft as a planned reorganization; `submit` sends it to the other administrator. */
  async savePlan({ name, day, note, submit }) {
    const { id = null } = this.plan ?? {};
    const saved = await saveChangeSet({ id, name, effectiveDate: day, note, ops: this.draft.opsOn(day) });
    if (!saved.ok) throw new Error(writeErrorText(saved.error));
    if (submit) {
      const sent = await submitChangeSet(saved.changeSet.id);
      if (!sent.ok) {
        // The plan exists now; the next attempt changes it instead of making another one.
        this.plan = { ...(this.plan ?? { view: this.live.view }), id: saved.changeSet.id, name, note, effectiveDate: day };
        throw new Error(writeErrorText(sent.error));
      }
    }
    await this.endEdit();
    await this.readWaiting();
    this.go('history');
    this.toast(et(submit ? 'plan_sent' : 'plan_kept'), 'success');
  }

  /** Opens a planned reorganization in the editor; an unsaved draft is given up only when asked. */
  async editPlan(plan) {
    const full = plan.id && !plan.ops ? { ...(await getChangeSet(plan.id)).changeSet } : plan;
    if (!this.draft && (!this.stored || this.stored.plan?.id === full.id)) {
      await this.startEdit(full);
      return true;
    }
    return new Promise((resolve) => {
      const win = openConfirmWindow({
        kind: 'archive', title: et('draft_replace_title'), subject: full.name || et('new_plan'), consequence: et('draft_replace_note'),
        submitLabel: et('draft_replace_submit'),
        onSubmit: async () => {
          if (this.draft) await this.endEdit();
          this.stored = null;
          await this.startEdit(full);
          resolve(true);
        },
      });
      win.addEventListener('closed', () => resolve(false));
    });
  }

  // ---- what is shown -------------------------------------------------------------------------------------

  go(view) {
    this.view = view;
    if (view !== 'chart') {
      this.options.inline = null;
      this.multi.clear();
      this.selection = null;
    }
    this.screen.redraw('view');
  }

  /** The structure of another day; null or today returns to the current one. */
  async showDay(day) {
    this.preview = null;
    try {
      this.past = !day || day === this.today ? null : (await send('orgStructureRequest', { at: day })).view;
    } catch (err) {
      this.fail(err);
      return;
    }
    this.leavePlace();
  }

  async showPlan(id) {
    const answer = await previewChangeSet(id);
    if (!answer.preview) {
      this.fail(answer.error ?? answer.results.find((r) => !r.ok)?.error);
      return;
    }
    this.past = null;
    this.preview = { plan: answer.changeSet, before: answer.live, after: answer.preview };
    this.leavePlace();
  }

  leavePlace() {
    this.selection = null;
    this.path = [];
    this.options.focus = null;
    this.rebuild();
    this.go('chart');
    this.screen.fit();
  }

  setMode(mode) {
    if (this.options.mode === mode) return;
    Object.assign(this.options, { mode, inline: null });
    this.options.collapsed.clear();
    this.path = [];
    this.keepOptions();
    this.screen.redraw();
    this.screen.fit();
  }

  /** `horizontal`, `functional`, `minimap` flip; `detail` takes a value. */
  setOption(name, value = !this.options[name]) {
    this.options[name] = value;
    this.keepOptions();
    if (name === 'detail') this.screen.chart().detailChanged();
    else this.screen.redraw();
    if (name === 'horizontal') this.screen.fit();
  }

  keepOptions() {
    const { mode, horizontal, detail, functional, minimap } = this.options;
    try {
      localStorage.setItem(PREFERENCES, JSON.stringify({ mode, horizontal, detail, functional, minimap }));
    } catch {
      // The choice then holds for this visit only.
    }
  }

  /** Shows only the branch of a unit; null shows everything. */
  setFocus(unitId) {
    this.options.focus = unitId && this.structure.unit(unitId)?.parentId ? unitId : null;
    this.path = [];
    if (unitId) this.options.collapsed.delete(unitId);
    if (this.view !== 'chart') this.go('chart');
    this.screen.redraw();
    this.screen.fit();
  }

  /** Folds everything below a level of the structure: 1 is the top, 0 opens everything. */
  openTo(level) {
    const { structure: s, options } = this;
    options.collapsed.clear();
    if (!level) for (const id of s.units.keys()) options.expanded.add(id);
    else if (options.mode === 'units') {
      for (const u of s.units.values()) if (u.childIds.length && s.path(u.id).length >= level) options.collapsed.add(u.id);
    } else for (const p of s.positions.values()) if (p.reportIds.length && s.above(p.id).length + 1 >= level) options.collapsed.add(p.id);
    this.screen.redraw();
    this.screen.fit();
  }

  select(selection, { path = [], quiet = false } = {}) {
    this.selection = selection;
    this.path = path;
    this.screen.redraw(quiet ? 'selection-quiet' : 'selection');
  }

  /** Brings a unit, a position or a person (by the main position) onto the chart, unfolding what hides it. */
  show(kind, id, { path = false } = {}) {
    const { structure: s, options } = this;
    if (kind === 'person') {
      const main = s.mainPosition(id);
      if (!main) {
        this.toast(et('person_not_placed', { person: this.personName(id) }));
        return;
      }
      this.show('position', main, { path });
      return;
    }
    if (!this.exists({ kind, id })) {
      this.toast(et('gone'));
      return;
    }
    const unitId = kind === 'unit' ? id : s.position(id).unitId;
    for (const u of s.path(unitId)) if (u.id !== unitId || options.mode === 'people') options.collapsed.delete(u.id);
    if (kind === 'position') {
      const line = [id, ...s.above(id)];
      options.expanded.add(unitId);
      line.slice(1).forEach((x) => options.collapsed.delete(x));
      if (options.mode === 'people') line.forEach((x) => options.peek.add(x));
      else options.peek.add(unitId);
    }
    if (options.focus && !s.subtree(options.focus).includes(unitId)) options.focus = null;
    this.selection = { kind, id };
    this.path = path ? this.pathTo(kind, id) : [];
    if (this.view !== 'chart') {
      this.view = 'chart';
      this.screen.redraw('view');
    } else this.screen.redraw('selection');
    const chart = this.screen.chart();
    chart.reveal(chart.cardFor(this.selection), true);
  }

  pathTo(kind, id) {
    const s = this.structure;
    if (this.options.mode === 'units') return s.path(kind === 'unit' ? id : s.position(id).unitId).map((u) => u.id);
    const start = kind === 'unit' ? s.unit(id).headId : id;
    return start ? [start, ...s.above(start)] : [];
  }

  /** Units, positions and people whose names have the typed words, the best first. */
  find(text) {
    const s = this.structure;
    const words = fold(text).split(/\s+/).filter(Boolean);
    if (!words.length) return [];
    const score = (...fields) => {
      const all = fold(fields.join(' '));
      if (!words.every((w) => all.includes(w))) return 0;
      const first = fold(fields[0]);
      return first.startsWith(words[0]) ? 3 : first.split(/\s+/).some((w) => w.startsWith(words[0])) ? 2 : 1;
    };
    const out = [];
    for (const u of s.units.values()) {
      const n = score(u.name, u.short, u.code);
      if (n) out.push({ kind: 'unit', id: u.id, score: n, name: u.name, note: s.path(u.id).slice(0, -1).map((x) => x.short || x.name).join(' / ') || s.types.get(u.typeId)?.name || '' });
    }
    for (const p of s.positions.values()) {
      const holder = s.holder(p.id);
      const n = score(holder?.name ?? et('vacancy'), p.name);
      if (n) out.push({ kind: 'position', id: p.id, score: n, name: holder?.name ?? et('vacancy'), note: `${p.name}, ${s.unit(p.unitId).name}`, person: holder });
    }
    return out.sort((a, b) => b.score - a.score || a.name.localeCompare(b.name, I18n.getLanguage()));
  }

  // ---- changes made on the chart ------------------------------------------------------------------------------

  verdict(source, target) { return dropVerdict(this.structure, this.options.mode, source, target, et); }

  onDrop(verdict) {
    this.multi.clear();
    if (!verdict.ask) {
      this.change(verdict.label, verdict.ops);
      return;
    }
    const { ask } = verdict;
    if (ask.window === 'assign') this.act('assign', ask.positionId, null, { person: ask.person });
    else this.act('new-position', ask.unitId, null, { person: ask.person });
  }

  onRefuse(text) { this.toast(text, 'warning'); }

  onSelect(selection, { quiet = false } = {}) { this.select(selection, { quiet }); }

  onMulti(id) {
    if (!this.multi.delete(id)) this.multi.add(id);
    // The first of a group is usually the one clicked before.
    if (this.multi.size === 1 && this.selection?.kind === 'position' && this.selection.id !== id) this.multi.add(this.selection.id);
    this.selection = null;
    this.screen.redraw();
  }

  onDragStart() { this.screen.dragStarted(); }

  onOpen(kind, id) {
    if (this.options.edit) this.act(kind === 'unit' ? 'edit-unit' : 'edit-position', id);
    else {
      this.select({ kind, id });
      this.screen.openPanel(true);
    }
  }

  onMenu(rect, kind, id) { this.screen.cardMenu(rect, kind, id); }

  onAct(name, id) { this.act(name, id); }

  /** Hands an action of a button, a card or a menu to the screen. */
  act(name, id = '', anchor = null, extra = {}) { this.screen.act(name, id, anchor, extra); }

  inset() { return this.screen.inset(); }

  /** What was typed on a card: the name of a unit or a position, or a new position with its person. */
  async onInline(inline, typed) {
    this.options.inline = null;
    if (!inline || !typed) {
      this.screen.redraw();
      return;
    }
    if (inline.kind === 'unit') {
      await this.change(et('done.unit_renamed', { unit: typed.title }), (s) => updateUnit(s, inline.id, {
        name: typed.title,
        // The code of a unit just added was made of its working name.
        ...(inline.fresh ? { code: codeFor(s, typed.title) } : {}),
      }));
      return;
    }
    if (inline.kind === 'position') {
      await this.change(et('done.position_renamed', { position: typed.title }), (s) => updatePosition(s, inline.id, { name: typed.title }));
      return;
    }
    const id = tempId('p');
    if (typed.who && !typed.person) this.toast(et(typed.matches ? 'typed_ambiguous' : 'typed_unknown', { name: typed.who }), 'warning');
    await this.change(et('done.position_new', { position: typed.title }), (s) => [
      createPosition(id, { unitId: inline.unitId, name: typed.title, roleId: roleFor(s, typed.title) }),
      ...(inline.head ? setHead(s, inline.unitId, id) : []),
      ...(typed.person ? assignPerson(s, id, typed.person, { share: shareLeft(s, typed.person) }) : []),
    ], { inline: typed.again ? { kind: 'seat', unitId: inline.unitId, head: false } : null });
  }

  /** Adds a unit under `parentId` (null = top) and lets its name be typed on the card at once. */
  async addUnit(parentId, after = null) {
    const id = tempId('u');
    this.options.collapsed.delete(parentId);
    const name = et('new_unit_name');
    await this.change(et('done.unit_new'), (s) => {
      const ops = [];
      let types = s.unitTypes;
      if (!types.length) {
        const made = defaultTypes(et);
        types = made.types;
        ops.push(...made.ops);
      }
      const typeId = parentId ? typeBelow(types, s.unit(parentId).typeId) : types[0].id;
      ops.push(createUnit(id, { name, code: codeFor(s, name), typeId, parentId }));
      if (after) {
        const order = s.unit(parentId).childIds;
        const at = order.indexOf(after);
        ops.push(...setOrder('unit', [...order.slice(0, at + 1), id, ...order.slice(at + 1)]));
      }
      return ops;
    }, { select: { kind: 'unit', id }, inline: { kind: 'unit', id, fresh: true } });
  }

  /** Moves a unit one place earlier (-1) or later (1) among those next to it. */
  shiftUnit(unitId, by) {
    const u = this.structure.unit(unitId);
    this.change(et('done.order'), (s) => {
      const order = [...(u.parentId ? s.unit(u.parentId).childIds : s.rootUnits)];
      const at = order.indexOf(unitId);
      order.splice(at + by, 0, order.splice(at, 1)[0]);
      return setOrder('unit', order);
    });
  }

  /** The unit new things go to when nothing else was said: the selected one, that of the selected position, the top. */
  unitInHand() {
    const { selection, structure: s } = this;
    if (selection && selection.kind !== 'person') return selection.kind === 'unit' ? selection.id : s.position(selection.id).unitId;
    return this.options.focus ?? s.rootUnits[0] ?? null;
  }

  /** The type a unit gets under another one when nobody chose it. */
  typeUnder(parentId) { return typeBelow(this.structure.unitTypes, this.structure.unit(parentId)?.typeId ?? null); }

  moveUnitTo(unitId, parentId) {
    const s = this.structure;
    this.change(et('done.unit_moved', { unit: s.unit(unitId).name, target: s.unit(parentId)?.name ?? et('top_level') }), () => moveUnit(unitId, parentId));
  }

  flush() { this.draft?.flush(); }

  leave() {
    this.draft?.flush();
    if (this.draft) sidebarShell.setOverride(null);
  }
}
