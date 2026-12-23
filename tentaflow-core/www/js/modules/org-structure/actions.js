// =============================================================================
// File: modules/org-structure/actions.js
// Description: Every named action of the structure screen. Buttons, cards,
//   menus and keys only name what they want (`data-act`), so the same action
//   does the same thing wherever it was asked for.
// =============================================================================

import { positionLabel } from '/js/modules/org-structure/diff.js';
import {
  endFunctionalLine, freePosition, transferPosition, updateAssignment, updatePosition,
} from '/js/modules/org-structure/edit-ops.js';
import { departureWindow } from '/js/modules/org-structure/departure-window.js';
import { roleOptions, unitOptions } from '/js/modules/org-structure/form.js';
import { changesWindow, dayWindow, discardWindow, pasteWindow, saveWindow, templateWindow, warningsWindow } from '/js/modules/org-structure/draft-windows.js';
import { exportWindow } from '/js/modules/org-structure/export-window.js';
import { importWindow } from '/js/modules/org-structure/import-window.js';
import {
  addMenu, dayMenu, headMenu, openMenu, personMenu, positionMenu, unitMenu, vacancyMenu, viewMenu,
} from '/js/modules/org-structure/menus.js';
import { et } from '/js/modules/org-structure/texts.js';
import {
  assignWindow, choosePhoto, closePositionsWindow, choiceWindow, positionWindow, removeUnitWindow, savePhoto, unitWindow,
} from '/js/modules/org-structure/windows.js';

/** `screen` is the frame (index.js): panels, views and the presentation. */
export function createActions(app, screen) {
  const { options } = app;
  const draw = () => app.screen.redraw('chart');

  const showChart = () => { if (app.view !== 'chart') app.go('chart'); };

  const rename = (kind, id) => {
    options.inline = { kind, id };
    showChart();
    draw();
  };

  const marked = () => ({
    ids: [...app.multi],
    after: () => {
      app.multi.clear();
      app.screen.redraw();
    },
  });

  const moveMany = (anchor) => choiceWindow(app, {
    ...marked(),
    title: et('many_move_title', { count: app.multi.size }), icon: 'move', label: et('unit'), options: unitOptions(app.structure), submitLabel: et('move'), anchor,
    done: (count, unitId) => et('done.positions_moved', { count, unit: app.structure.unit(unitId).name }),
    build: (s, ids, unitId) => ids.filter((id) => s.position(id).unitId !== unitId).flatMap((id) => transferPosition(id, unitId)),
  });

  const roleMany = (anchor) => choiceWindow(app, {
    ...marked(),
    title: et('many_role_title', { count: app.multi.size }), icon: 'tag', label: et('role'), options: roleOptions(app.structure), submitLabel: et('change'), anchor,
    done: (count) => et('done.positions_role', { count }),
    build: (s, ids, roleId) => ids.flatMap((id) => updatePosition(s, id, { roleId: roleId || null })),
  });

  return {
    // ---- the frame ------------------------------------------------------------------------------------
    view: (id) => {
      screen.openSide(false, { drawerOnly: true });
      app.go(id);
    },
    // On a phone the title of this screen takes the place of the platform's header.
    nav: () => document.getElementById('mobile-menu-btn')?.click(),
    'side-toggle': () => screen.openSide(!screen.sideOpen),
    'panel-toggle': () => screen.openPanel(!screen.panelOpen),
    'panel-close': () => screen.openPanel(false),
    'close-panels': () => { screen.openSide(false); screen.openPanel(false); },
    room: () => screen.toggleRoom(),
    'dock-chart': () => { screen.openSide(false); screen.openPanel(false); },
    'dock-side': () => { const open = !screen.sideOpen; screen.openPanel(false); screen.openSide(open); },
    'dock-panel': () => { const open = !screen.panelOpen; screen.openSide(false); screen.openPanel(open); },
    details: () => screen.openPanel(true),
    escape: () => {
      if (app.multi.size) {
        app.multi.clear();
        app.screen.redraw();
      } else if (app.path.length) app.select(app.selection, { quiet: true });
      else if (app.selection) app.select(null);
      else if (options.focus) app.setFocus(null);
    },

    // ---- what is shown -----------------------------------------------------------------------------------
    me: () => app.show('person', `user:${app.me}`, { path: true }),
    today: () => app.showDay(null),
    'other-day': (_, anchor) => dayWindow(app, anchor),
    search: () => {
      showChart();
      screen.search.focus();
    },
    'day-menu': async (_, anchor) => openMenu(anchor, dayMenu(app, await screen.changedDays())),
    'view-menu': (_, anchor) => openMenu(anchor, viewMenu(app), et('view')),
    present: () => screen.present(),
    branch: (id) => app.setFocus(id || null),
    minimap: () => app.setOption('minimap'),
    export: (id) => exportWindow(app, id || null),
    'show-unit': (id) => app.show('unit', id),
    'show-position': (id) => (app.view === 'chart' ? app.show('position', id) : app.select({ kind: 'position', id })),
    'show-person': (key) => app.show('person', key),
    'unit-people': (id) => { app.listFilter = { unit: id }; app.go('list'); },
    'who-sees': (key) => { app.visibilityOf = key.slice(5); app.go('visibility'); },
    fold: (id) => { if (!options.collapsed.delete(id)) options.collapsed.add(id); draw(); },
    peek: (id) => { options.peek.add(id); draw(); },
    more: (id) => { options.expanded.add(id); draw(); },
    fewer: (id) => { options.expanded.delete(id); draw(); },
    'panel-menu': (_, anchor) => {
      const { selection } = app;
      openMenu(anchor, { unit: unitMenu, position: positionMenu, person: personMenu }[selection.kind](app, selection.id));
    },

    // ---- the draft ------------------------------------------------------------------------------------------
    edit: () => app.startEdit(),
    'end-edit': (_, anchor) => discardWindow(app, anchor),
    discard: (_, anchor) => discardWindow(app, anchor),
    save: (_, anchor) => saveWindow(app, anchor),
    undo: () => app.undo(),
    redo: () => app.redo(),
    warnings: () => warningsWindow(app),
    changes: () => changesWindow(app),
    'add-menu': (_, anchor) => openMenu(anchor, addMenu(app)),
    paste: (_, anchor) => pasteWindow(app, anchor),
    template: (_, anchor) => templateWindow(app, anchor),
    import: (_, anchor) => importWindow(app, anchor),
    first: () => app.addUnit(null),

    // ---- units ------------------------------------------------------------------------------------------------
    'new-unit': (id, anchor) => unitWindow(app, null, { parentId: id || null, anchor }),
    'edit-unit': (id, anchor) => unitWindow(app, id, { anchor }),
    'rename-unit': (id, anchor) => (options.mode === 'units' ? rename('unit', id) : unitWindow(app, id, { anchor })),
    'remove-unit': (id, anchor) => removeUnitWindow(app, id, anchor),
    'add-child': (id) => {
      showChart();
      return options.mode === 'units' ? app.addUnit(id) : unitWindow(app, null, { parentId: id });
    },
    'add-sibling': (id) => app.addUnit(app.structure.unit(id).parentId, id),

    // ---- positions ------------------------------------------------------------------------------------------------
    'new-position': (id, anchor, { person = null } = {}) => positionWindow(app, null, { unitId: id || app.unitInHand(), person }, anchor),
    'new-head': (id, anchor) => positionWindow(app, null, { unitId: id, name: et('head_position'), place: 'head' }, anchor),
    'edit-position': (id, anchor) => positionWindow(app, id, {}, anchor),
    'rename-position': (id) => rename('position', id),
    'close-position': (id, anchor) => closePositionsWindow(app, [id], anchor),
    'add-seat': (id) => {
      options.expanded.add(id);
      options.inline = { kind: 'seat', unitId: id, head: false };
      draw();
    },
    'add-head': (id, anchor) => {
      if (app.structure.unit(id).positionIds.length) {
        openMenu(anchor ?? screen.anchorAt(id), headMenu(app, id), et('pick_head'));
        return;
      }
      options.inline = { kind: 'seat', unitId: id, head: true };
      draw();
    },
    'add-report': (id, anchor) => {
      const s = app.structure;
      const { unitId } = s.position(id);
      positionWindow(app, null, { unitId, reportsTo: s.unit(unitId).headId === id ? null : id }, anchor);
    },
    assign: (id, anchor, { person = null } = {}) => assignWindow(app, id, { person, anchor }),
    'free-position': (id) => {
      const s = app.structure;
      app.change(et('done.freed', { person: s.holder(id).name, position: s.position(id).name }), (now) => freePosition(now, id));
    },
    'main-position': (id) => app.change(et('done.main', { position: positionLabel(app.structure, id, et) }), (s) => updateAssignment(s.holder(id), { isPrimary: true })),
    'end-line': (id, _, { target }) => app.change(et('done.line_ended'), () => endFunctionalLine(id, target)),
    'place-person': (key, anchor) => openMenu(anchor, vacancyMenu(app, key), app.personName(key)),
    'many-move': (_, anchor) => moveMany(anchor),
    'many-role': (_, anchor) => roleMany(anchor),
    'many-close': (_, anchor) => closePositionsWindow(app, [...app.multi], anchor),
    'many-clear': () => {
      app.multi.clear();
      app.screen.redraw();
    },

    // ---- people ------------------------------------------------------------------------------------------------------
    photo: (key, anchor) => {
      if (!app.photos.has(key)) {
        choosePhoto(app, key);
        return;
      }
      openMenu(anchor, [
        { label: et('photo_other'), icon: 'image', run: () => choosePhoto(app, key) },
        { label: et('photo_remove'), icon: 'trash', danger: true, run: () => savePhoto(app, key, null) },
      ]);
    },
    'add-absence': (key, anchor) => screen.covers.addAbsence({ userId: key?.slice(5) || null, anchor }),
    'add-cover': (key, anchor) => screen.covers.addDeputy({ userId: key?.slice(5) || null, anchor }),
    departure: (key, anchor) => departureWindow(app, key, { anchor, changed: () => screen.people() }),
  };
}
