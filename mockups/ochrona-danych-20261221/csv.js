// =============================================================================
// File: csv.js - The exports: the same filter and rights as the list on screen,
// a preview, and a file that a spreadsheet opens with Polish letters intact.
// =============================================================================
(() => {
  const OD = window.OD;
  const { esc, count } = OD;
  // Match the dashboard's org_structure import/export rules, including padded full-width signs.
  const cell = (v) => {
    let s = String(v ?? '');
    if (/^(?:['\u200b\ufeff]|[^\S\t\r\n])*[=+\-@\t\r＝＋－＠]/u.test(s)) s = `'${s}`;
    return /[";\r\n]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
  };
  const build = (rows) => rows.map((r) => r.map(cell).join(';')).join('\r\n');
  OD.download = (blob, name) => {
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = name;
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 2000);
  };
  const offer = ({ name, lead, rows, scope }) => {
    const csv = build(rows);
    const view = OD.view;
    OD.window({
      title: 'Pobierz CSV', subtitle: name, icon: 'download', width: 760,
      body: `<p class="w-lead">${lead}</p><pre class="csv" tabindex="0" aria-label="Podgląd pliku">${esc(csv)}</pre>`,
      foot: '<div class="wfoot"><tf-button variant="ghost" data-action="cancel">Anuluj</tf-button><tf-button variant="secondary" icon="copy" data-action="copy">Kopiuj</tf-button><tf-button variant="primary" icon="download" data-action="save">Pobierz plik</tf-button></div>',
      action: async (act, win) => {
        if (view !== OD.view || !OD.me().csv || !OD.me()[scope] || (scope === 'jobs' && OD.partial())) {
          win.close(true);
          OD.toast('Eksport niedostępny', 'Zamknij podgląd i sprawdź dostęp do listy.', 'info');
          return;
        }
        if (act === 'copy') {
          try { await navigator.clipboard.writeText(csv); OD.toast('Skopiowano', count(rows.length - 1, 'wiersz', 'wiersze', 'wierszy')); } catch { getSelection().selectAllChildren(win.querySelector('.csv')); OD.toast('Zaznaczono tekst', 'Przeglądarka nie pozwala kopiować automatycznie. Użyj skrótu kopiowania.', 'info'); }
          return;
        }
        OD.download(new Blob(['\ufeff', csv], { type: 'text/csv;charset=utf-8' }), name);
        win.close(true); OD.toast('Przygotowano plik', name);
      },
    });
  };
  const day = () => OD.isoDay(OD.now());

  OD.jobRows = () => {
    const head = ['task_id', 'operation', 'operation_id', 'attempt_id', 'attempt_no', 'initiator_id', 'initiator_name', 'task_start', 'attempt_start', 'attempt_end', 'result', 'model_id', 'model_name', 'model_version', 'model_revision', 'model_sha256', 'model_role', 'other_models', 'personal_data', 'personal_data_source', 'purpose', 'activity_type', 'activity_id', 'activity_register', 'inputs'];
    const rows = [head];
    const status = { ok: 'gotowe', err: 'błąd', unknown: 'wynik nieznany', live: 'w toku' };
    for (const job of OD.filteredJobs()) {
      const { run } = job;
      const attempts = OD.matchingAttempts(job);
      const starter = [run.who, OD.who(run.who).name, OD.isoTime(run.start)];
      const privacy = [
        OD.PERSONAL[job.personal.value].toLowerCase(), job.personal.manual ? 'ręcznie' : 'automatycznie',
        job.purpose?.text || '', job.ref ? { in: 'wewnętrzna', out: 'zewnętrzna' }[job.ref.kind] : '',
        job.ref?.id || '', job.ref?.register || '',
      ];
      // Registration precedes dispatch. Unknown inputs cannot be represented as a confirmed empty list.
      if (!run.allAttempts.length) {
        rows.push([run.id, run.type, '', '', '', ...starter, '', '', 'przed pierwszą próbą', '', '', '', '', '', '', '', ...privacy, '']);
      }
      for (const a of attempts) {
        const m = OD.MODELS[a.model];
        const other = (a.also || []).map(({ role, model }) => ({
          role, model_id: OD.MODELS[model].id, version: OD.MODELS[model].ver,
          revision: OD.MODELS[model].rev, sha256: OD.MODELS[model].sha,
        }));
        const inputs = a.inputs.map((i) => ({ asset_id: OD.inputId(i, run), version: i.v, ...(i.files ? { files: i.files } : {}) }));
        rows.push([
          run.id, run.type, a.call.id, a.id, a.no, ...starter, OD.isoTime(run.start + a.t),
          a.d === null ? '' : OD.isoTime(run.start + a.t + a.d), status[a.status],
          m.id, m.name, m.ver, m.rev, m.sha, a.role || '', other.length ? JSON.stringify(other) : '',
          ...privacy, JSON.stringify(inputs),
        ]);
      }
    }
    return rows;
  };
  OD.exportJobs = () => {
    if (!OD.me().csv || !OD.me().jobs || OD.partial()) return;
    const rows = OD.jobRows(); const jobs = OD.filteredJobs().length; const f = OD.ui.jobs;
    const used = [f.from && `od ${OD.dayFromIso(f.from)}`, f.to && `do ${OD.dayFromIso(f.to)}`, f.who && OD.who(f.who).name, f.asset && OD.ASSETS[f.asset].name, f.model && OD.modelLabel(f.model), f.personal && `dane osobowe: ${OD.PERSONAL[f.personal].toLowerCase()}`].filter(Boolean);
    const waiting = rows.some((row) => row[3] === '') ? ' Zadanie przed pierwszą próbą ma własny wiersz bez modelu i danych.' : '';
    const scope = used.length ? 'Wybrane filtry obejmują ' + esc(used.join(', ')) : 'Plik obejmuje wszystkie dostępne zadania';
    offer({ name: `zadania-ai-${day()}.csv`, rows, scope: 'jobs', lead: `<b>${count(jobs, 'zadanie', 'zadania', 'zadań')}, ${count(rows.length - 1, 'wiersz', 'wiersze', 'wierszy')}.</b> Jeden wiersz odpowiada jednej próbie z jej modelem i wersjami danych.${waiting} ${scope}.` });
  };
  OD.registerRows = (type) => {
    const def = OD.entryDef[type]; const fields = def.fields.filter((f) => f.key !== 'assets');
    return [['id', ...fields.map((f) => f.key), 'asset_ids', 'revision', 'created_at', 'updated_at', 'updated_by'], ...OD.filteredEntries(type).map((e) => [e.id, ...fields.map((f) => (f.kind === 'person' || f.kind === 'tags' ? OD.entryText(f, e[f.key]) : e[f.key])), e.assets.slice().sort().join('|'), e.rev, OD.isoTime(e.log[e.log.length - 1].at), OD.isoTime(e.log[0].at), OD.who(e.log[0].by).name])];
  };
  OD.exportRegister = (type) => {
    if (!OD.me().csv || !OD.me()[type]) return;
    const rows = OD.registerRows(type); const n = rows.length - 1; const all = OD.world()[OD.entryDef[type].list].length;
    offer({ name: `${type === 'act' ? 'czynnosci' : 'naruszenia'}-${day()}.csv`, rows, scope: type, lead: `<b>${count(n, ...OD.entryDef[type].forms)}${n < all ? ` z ${all}, zgodnie z filtrami` : ''}.</b> Jeden wiersz to jeden wpis. Kolumna asset_ids zawiera numery wszystkich powiązanych zasobów.` });
  };
})();
