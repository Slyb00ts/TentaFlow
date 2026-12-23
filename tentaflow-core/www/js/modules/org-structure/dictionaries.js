// =============================================================================
// File: modules/org-structure/dictionaries.js
// Description: The two dictionaries the structure is built of: the roles
//   positions have and the types of units. They hold outside the draft, so a
//   change is written at once.
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-textarea.js';
import { setOrder, updatePosition } from '/js/modules/org-structure/edit-ops.js';
import { formGrid, iconInput, selectInput, textInput, toggleInput } from '/js/modules/org-structure/form.js';
import { fold } from '/js/modules/org-structure/structure.js';
import { emptyHtml } from '/js/modules/org-structure/draft-windows.js';
import { button, icon } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';
import { hint, need, openForm } from '/js/modules/org-structure/windows.js';
import { orgWrite, writeErrorText } from '/js/modules/org-structure/write.js';

const KINDS = ['management', 'technical', 'sales', 'external', 'other'];
const SCOPES = ['own', 'assigned', 'section', 'department', 'all'];
const TYPE_ICONS = ['building', 'layers', 'briefcase', 'users', 'flask', 'shield', 'globe', 'package', 'wallet', 'target'];

const small = (act, label, sprite, id, disabled = false) => button(act, label, { id, icon: sprite, variant: 'ghost', only: 'icon', disabled });

const rowHtml = ({ sprite, name, note, off = false, extra }) => `<div class="os-dict-row${off ? ' is-off' : ''}">${icon(sprite)}<span class="oc-who"><b>${escapeHtml(name)}</b><small>${escapeHtml(note)}</small></span>${extra}</div>`;

const inLanguage = (pairs) => {
  const list = pairs ?? [];
  return (list.find((x) => x[0] === I18n.getLanguage()) ?? list[0])?.[1] ?? '';
};

/** Runs several operations at once from today on; a refusal is thrown in words. */
async function batch(app, ops) {
  const answer = await app.send('orgBatchRequest', { ops, dryRun: false });
  if (!answer.applied) throw new Error(writeErrorText(answer.error ?? answer.results?.find((r) => !r.ok)?.error));
}

/** A change of a dictionary would pull the ground from under a draft that uses it. */
function freeOfDraft(app) {
  if (!app.draft?.ops.length) return true;
  app.toast(et('dictionary_finish_draft'), 'warning');
  return false;
}

// ---- roles ------------------------------------------------------------------------------------------

/** A role's name as the identifier the catalog keeps it under. */
const slugOf = (name) => fold(name).replace(/[^a-z0-9]+/g, '_').replace(/^[^a-z]+|_+$/g, '').slice(0, 50) || 'role';

export function rolesView(app, host) {
  let roles = null;
  let locales = [];

  async function read() {
    const [known, languages] = await Promise.all([
      ApiBinary.action('roleCatalogListRequest', {}), locales.length ? null : ApiBinary.one('roleCatalogListLocalesRequest'),
    ]);
    if (languages) locales = languages.locales;
    roles = (await Promise.all(known.roles.map((r) => ApiBinary.action('roleCatalogGetRequest', { id: r.id })))).map((x) => x.role);
    roles.sort((a, b) => Number(b.isActive) - Number(a.isActive) || inLanguage(a.nameTranslations).localeCompare(inLanguage(b.nameTranslations)));
  }

  const usedBy = (id) => [...app.liveStructure.positions.values()].filter((p) => p.roleId === id);

  function paint() {
    if (!host.isConnected) return;
    host.innerHTML = roles.length ? `<div class="os-dict">${roles.map((r) => {
      const name = inLanguage(r.nameTranslations);
      const count = usedBy(r.id).length;
      return rowHtml({
        sprite: r.isManager ? 'crown' : 'user', name, note: inLanguage(r.descriptionTranslations) || et('no_description'), off: !r.isActive,
        extra: `${r.isActive ? '' : `<span class="os-pill is-none">${escapeHtml(et('role_off'))}</span>`}`
          + `${count ? button('role-people', et('positions_count', { count }), { id: r.id, variant: 'link' }) : `<span class="os-dim">${escapeHtml(et('role_unused'))}</span>`}`
          + `${small('role-edit', et('edit_named', { name }), 'edit', r.id)}${small('role-off', et('role_turn_off', { name }), 'trash', r.id, !r.isActive)}`,
      });
    }).join('')}</div>` : emptyHtml('tag', et('roles_empty'));
  }

  async function changed(message) {
    app.toast(message, 'success');
    await app.readRoles();
    await read();
    await app.reload();
  }

  function roleWindow(role, anchor) {
    const names = new Map(role?.nameTranslations ?? []);
    const about = new Map(role?.descriptionTranslations ?? []);
    const own = I18n.getLanguage();
    const area = (value) => {
      const el = document.createElement('tf-textarea');
      el.setAttribute('rows', '2');
      el.setAttribute('value', value ?? '');
      return el;
    };
    const fields = new Map(locales.map((l) => [l.code, { name: textInput(names.get(l.code) ?? ''), about: area(about.get(l.code)) }]));
    const main = fields.get(own) ?? [...fields.values()][0];
    main.about.setAttribute('placeholder', et('role_about_placeholder'));
    const kind = selectInput(KINDS.map((x) => [x, et(`role_kind_${x}`)]), role?.kind ?? 'technical');
    const scope = selectInput(SCOPES.map((x) => [x, et(`role_scope_${x}`)]), role?.defaultVisibilityScope ?? 'assigned');
    const manager = toggleInput(role?.isManager ?? false, et('role_manager'));
    const active = toggleInput(role?.isActive ?? true, et('role_active'));
    const more = document.createElement('tf-disclosure');
    more.setAttribute('summary', et('role_languages'));
    more.append(formGrid(locales.filter((l) => fields.get(l.code) !== main).flatMap((l) => [
      [`${et('name')} (${l.code.toUpperCase()})`, fields.get(l.code).name], [`${et('description')} (${l.code.toUpperCase()})`, fields.get(l.code).about],
    ])));
    openForm({
      title: role ? et('role_title', { name: inLanguage(role.nameTranslations) }) : et('role_new'), icon: 'badge-check', size: 'sm', anchor, submitLabel: et('save_fields'),
      sections: [formGrid([
        [et('name'), main.name], [et('description'), main.about], [et('role_kind'), kind], [et('role_scope'), scope, et('role_scope_hint')], ['', manager], role && !role.isActive && ['', active],
      ]), locales.length > 1 && more],
      submit: async () => {
        const name = main.name.value.trim();
        need(name, 'role_name_needed');
        need(!roles.some((r) => r.id !== role?.id && fold(inLanguage(r.nameTranslations)) === fold(name)), 'role_exists');
        // The catalog wants every language; what nobody translated says the same as here.
        const nameTranslations = [...fields].map(([code, f]) => [code, f.name.value.trim() || name]);
        const text = main.about.value.trim();
        const descriptionTranslations = text ? [...fields].map(([code, f]) => [code, f.about.value.trim() || text]) : [];
        const common = { kind: kind.value, nameTranslations, descriptionTranslations, isManager: manager.checked, defaultVisibilityScope: scope.value };
        if (role) await ApiBinary.action('roleCatalogUpdateRequest', { id: role.id, ...common, reactivate: !role.isActive && active.checked });
        else {
          const taken = new Set(roles.map((r) => r.slug));
          const base = slugOf(name);
          let slug = base;
          for (let i = 2; taken.has(slug); i += 1) slug = `${base.slice(0, 46)}_${i}`;
          await ApiBinary.action('roleCatalogCreateRequest', { slug, ...common, icon: null, colorHint: null });
        }
        await changed(et(role ? 'done.changed' : 'role_added', { name }));
      },
    });
  }

  /** A role stays in the history of the positions that had it, so it is turned off, not erased. */
  function turnOff(role, anchor) {
    const name = inLanguage(role.nameTranslations);
    const used = usedBy(role.id);
    const others = roles.filter((r) => r.isActive && r.id !== role.id).map((r) => [r.id, inLanguage(r.nameTranslations)]);
    const to = used.length ? selectInput([['', et('none')], ...others], others[0]?.[0] ?? '') : null;
    openForm({
      title: et('role_off_title', { name }), icon: 'trash', size: 'sm', anchor, submitLabel: et(to ? 'replace_and_turn_off' : 'turn_off'), submitVariant: 'danger',
      sections: [to && formGrid([[et('replace_with'), to]]), hint(to ? et('role_off_used', { count: used.length }) : et('role_off_note'))],
      submit: async () => {
        if (to) {
          const s = app.liveStructure;
          await batch(app, used.flatMap((p) => updatePosition(s, p.id, { roleId: to.value || null })).map((op) => ({ ...op, from: app.today })));
        }
        await ApiBinary.action('roleCatalogDeactivateRequest', { id: role.id });
        await changed(et('role_was_off', { name }));
      },
    });
  }

  const byId = (id) => roles.find((r) => r.id === id);

  return {
    tools: () => `<b class="os-tools-title">${escapeHtml(et('view_roles'))}</b><span class="tf-toolbar-spacer"></span>${button('role-new', et('role_new'), { variant: 'primary', icon: 'plus' })}`,
    draw() {
      if (roles) paint();
      else read().then(paint, (err) => { host.innerHTML = emptyHtml('alert', et('load_failed', { message: err.message || '' })); });
    },
    acts: {
      'role-new': (_, anchor) => roles && roleWindow(null, anchor),
      'role-edit': (id, anchor) => roleWindow(byId(id), anchor),
      'role-off': (id, anchor) => { if (freeOfDraft(app)) turnOff(byId(id), anchor); },
      'role-people': (id) => { app.listFilter = { role: id }; app.go('list'); },
    },
  };
}

// ---- types of units -------------------------------------------------------------------------------------

export function typesView(app, host) {
  const types = () => app.live.unitTypes;
  const unitsOf = (id) => [...app.liveStructure.units.values()].filter((u) => u.typeId === id);

  function draw() {
    host.innerHTML = types().length ? `<div class="os-dict">${types().map((t, i) => {
      const count = unitsOf(t.id).length;
      return rowHtml({
        sprite: t.icon || 'users', name: t.name, note: count ? et('units_count', { count }) : et('type_unused'),
        extra: `${small('type-up', et('type_up', { name: t.name }), 'chevron-up', t.id, !i)}${small('type-edit', et('edit_named', { name: t.name }), 'edit', t.id)}`
          + `${small('type-remove', et('remove_named', { name: t.name }), 'trash', t.id)}`,
      });
    }).join('')}</div>` : emptyHtml('layers', et('types_empty'));
  }

  async function changed(message) {
    await app.reload();
    app.toast(message, 'success');
  }

  function typeWindow(type, anchor) {
    const name = textInput(type?.name ?? '', { placeholder: et('type_name_placeholder') });
    const sprite = iconInput(type?.icon && !TYPE_ICONS.includes(type.icon) ? [type.icon, ...TYPE_ICONS] : TYPE_ICONS, type?.icon ?? 'users', et('icon'));
    openForm({
      title: type ? et('type_title', { name: type.name }) : et('type_new_title'), icon: 'layers', size: 'sm', anchor, submitLabel: et('save_fields'),
      sections: [formGrid([[et('name'), name], [et('icon'), sprite]]), hint(et('type_hint'))],
      submit: async () => {
        const title = name.value.trim();
        need(title, 'type_name_needed');
        need(!types().some((t) => t.id !== type?.id && fold(t.name) === fold(title)), 'type_exists');
        if (type) await orgWrite('orgUnitTypeUpdateRequest', { id: type.id, name: title, icon: sprite.value, clear: [] });
        else await orgWrite('orgUnitTypeCreateRequest', { name: title, icon: sprite.value });
        await changed(et(type ? 'done.changed' : 'type_added', { name: title }));
      },
    });
  }

  async function remove(type, anchor) {
    const used = unitsOf(type.id);
    if (types().length < 2) {
      app.toast(et('type_last'), 'warning');
      return;
    }
    const others = types().filter((t) => t.id !== type.id).map((t) => [t.id, t.name]);
    const to = used.length ? selectInput(others, others[0][0]) : null;
    openForm({
      title: et('type_remove_title', { name: type.name }), icon: 'trash', size: 'sm', anchor, submitLabel: et(to ? 'replace_and_remove' : 'remove'), submitVariant: 'danger',
      sections: [to && formGrid([[et('replace_with'), to]]), hint(to ? et('type_used', { count: used.length }) : et('type_remove_note'))],
      submit: async () => {
        await batch(app, [
          ...used.map((u) => ({ kind: 'unitUpdate', unitId: u.id, typeId: to.value, clear: [], from: app.today })), { kind: 'unitTypeDelete', id: type.id },
        ]);
        await changed(et('type_removed', { name: type.name }));
      },
    });
  }

  const byId = (id) => types().find((t) => t.id === id);

  return {
    tools: () => `<b class="os-tools-title">${escapeHtml(et('view_types'))}</b><span class="tf-toolbar-spacer"></span>${button('type-new', et('type_new'), { variant: 'primary', icon: 'plus' })}`,
    draw,
    acts: {
      'type-new': (_, anchor) => typeWindow(null, anchor),
      'type-edit': (id, anchor) => typeWindow(byId(id), anchor),
      'type-remove': (id, anchor) => { if (freeOfDraft(app)) remove(byId(id), anchor); },
      'type-up': async (id) => {
        if (!freeOfDraft(app)) return;
        const ids = types().map((t) => t.id);
        const at = ids.indexOf(id);
        ids.splice(at - 1, 0, ids.splice(at, 1)[0]);
        await batch(app, setOrder('unit_type', ids));
        await app.reload();
      },
    },
  };
}
