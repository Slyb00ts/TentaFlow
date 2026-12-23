// =============================================================================
// File: modules/org-structure/export-window.js
// Description: The structure as a file: a page to print, a picture, or the
//   table the import reads. The picture is drawn in the browser from what is
//   on the screen, a draft and a past day included; the table comes from the
//   server, which knows what of other people the asking one may see.
// =============================================================================

import { downloadBytes, downloadText } from '/js/lib/download.js';
import { formatDay } from '/js/lib/date-format.js';
import { escapeHtml } from '/js/utils.js';
import { chartPicture } from '/js/components/org-chart/picture.js';
import { section } from '/js/modules/org-structure/draft-windows.js';
import { formGrid, selectInput, toggleInput, unitOptions } from '/js/modules/org-structure/form.js';
import { Structure } from '/js/modules/org-structure/structure.js';
import { et } from '/js/modules/org-structure/texts.js';
import { block, openForm } from '/js/modules/org-structure/windows.js';

const PAPERS = ['A4', 'A3', 'A2'];
// A canvas beyond these bounds comes out blank in some browsers, without an error.
const MAX_SIDE = 8192;
const MAX_PIXELS = 60_000_000;

/** One unit with everything below it as a structure of its own. */
function branch(s, unitId) {
  if (!unitId) return s;
  const kept = new Set(s.subtree(unitId));
  const units = s.view.units.filter((u) => kept.has(u.unitId)).map((u) => (u.unitId === unitId ? { ...u, parentUnitId: null } : u));
  return new Structure({ ...s.view, units, positions: s.view.positions.filter((p) => kept.has(p.unitId)) }, { unitTypes: s.unitTypes, roles: [...s.roles.values()] });
}

async function toPng({ svg, width, height }) {
  const url = URL.createObjectURL(new Blob([svg], { type: 'image/svg+xml;charset=utf-8' }));
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    const scale = Math.min(2, MAX_SIDE / Math.max(width, height), Math.sqrt(MAX_PIXELS / (width * height)));
    const canvas = document.createElement('canvas');
    canvas.width = Math.floor(width * scale);
    canvas.height = Math.floor(height * scale);
    canvas.getContext('2d').drawImage(image, 0, 0, canvas.width, canvas.height);
    const blob = await new Promise((resolve) => { canvas.toBlob(resolve, 'image/png'); });
    if (!blob) throw new Error(et('export_png_failed'));
    return new Uint8Array(await blob.arrayBuffer());
  } finally {
    URL.revokeObjectURL(url);
  }
}

/** Opens the browser's print dialog on one landscape page; "Save as PDF" is one of its printers. */
function printPicture({ svg }, { paper, title }) {
  // Some browsers close the dialog without `afterprint`, so a frame left by an earlier print goes first.
  document.querySelector('.os-print-frame')?.remove();
  const frame = document.createElement('iframe');
  frame.className = 'os-print-frame';
  frame.setAttribute('aria-hidden', 'true');
  frame.addEventListener('load', () => {
    const page = frame.contentWindow;
    page.addEventListener('afterprint', () => frame.remove());
    page.focus();
    page.print();
  }, { once: true });
  frame.srcdoc = `<!doctype html><meta charset="utf-8"><title>${escapeHtml(title)}</title><style>@page{size:${paper} landscape;margin:8mm}`
    + 'html,body{margin:0;height:100%;-webkit-print-color-adjust:exact;print-color-adjust:exact}svg{display:block;width:100%;height:100%}'
    + `</style>${svg}`;
  document.body.append(frame);
}

export function exportWindow(app, unitId = null, anchor = null) {
  const s = app.structure;
  const draw = () => {
    const table = format.value === 'csv';
    paper.toggleAttribute('disabled', format.value !== 'pdf');
    for (const control of [mode, theme, names]) control.toggleAttribute('disabled', table);
    preview.innerHTML = table ? tableHtml(branch(s, unit.value)) : picture().svg;
  };
  // The server knows only what is saved, so a draft and a planned change have no table.
  const saved = !app.editing && !app.preview;
  const format = selectInput(['pdf', 'png', 'svg', ...(saved ? ['csv'] : [])].map((x) => [x, et(`export_${x}`)]), 'pdf', draw);
  const unit = selectInput([['', et('whole_organization')], ...unitOptions(s)], unitId ?? '', draw);
  const mode = selectInput([['units', et('export_units')], ['people', et('export_people')]], app.options.mode, draw);
  const paper = selectInput(PAPERS.map((x) => [x, et('paper_landscape', { paper: x })]), 'A3');
  const theme = selectInput([['light', et('theme_light')], ['dark', et('theme_dark')]], 'light', draw);
  const names = toggleInput(true, et('export_names'), draw);
  const preview = block('', 'os-picture');

  function picture() {
    const top = s.unit(unit.value || s.rootUnits[0]).name;
    return chartPicture(branch(s, unit.value), {
      mode: mode.value, names: names.checked, theme: theme.value, footer: `${top} · ${et('as_of', { date: formatDay(app.day) })}`,
      vacancy: et('vacancy'), people: (count) => et('people_count', { count }),
    });
  }

  function tableHtml(part) {
    const rows = part.unitsInOrder().flatMap((id) => part.rows(id).map((row) => [part.unit(id).name, part.position(row.id).name, part.holder(row.id)?.name ?? et('vacancy')]));
    return `<table>${[[et('col_unit'), et('col_position'), et('col_person')], ...rows].map((row, i) => (
      `<tr>${row.map((cell) => (i ? `<td>${escapeHtml(cell)}</td>` : `<th>${escapeHtml(cell)}</th>`)).join('')}</tr>`)).join('')}</table>`;
  }

  const right = block(section('eye', et('preview')), 'os-col');
  right.append(preview);
  const columns = block('', 'os-columns is-export');
  columns.append(formGrid([
    [et('export_format'), format],
    [et('export_scope'), unit],
    [et('export_view'), mode],
    [et('export_paper'), paper],
    [et('export_theme'), theme],
    ['', names, et('export_names_hint')],
  ], { panel: true }), right);
  draw();
  return openForm({
    title: et('export_title'), icon: 'download', size: 'lg', anchor, sections: [columns],
    submitLabel: () => et(format.value === 'pdf' ? 'export_print' : 'export_download'),
    submit: async () => {
      if (format.value === 'csv') {
        const file = await app.send('orgExportRequest', { format: 'csv', at: app.day === app.today ? null : app.day, unitId: unit.value || null });
        downloadBytes(file.fileName, file.bytes, file.mime);
        return;
      }
      const code = s.unit(unit.value || s.rootUnits[0]).code.toLowerCase().replace(/[^a-z0-9-]+/g, '-');
      const name = `${et('export_file')}-${code}-${app.day}`;
      const image = picture();
      if (format.value === 'pdf') printPicture(image, { paper: paper.value, title: name });
      else if (format.value === 'svg') downloadText(`${name}.svg`, image.svg, 'image/svg+xml');
      else downloadBytes(`${name}.png`, await toPng(image), 'image/png');
    },
  });
}
