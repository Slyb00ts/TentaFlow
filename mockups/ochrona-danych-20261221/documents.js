// ============ File: documents.js - Exercise the existing document workflow with the three local sample files. ============
(() => {
  const OD = window.OD;
  const { documentSamples: { sections, variants } } = OD;
  const newRecord = (version, id, by, at) => ({ version, id, by, at, revoked: null });
  OD.sampleDocuments = () => [
    newRecord('standard', 'DOK-2026-002', 'wilk', OD.START - 3600000),
    newRecord('short', 'DOK-2026-001', 'lis', OD.START - 86400000),
  ];
  const sample = (version) => `<article class="preview-copy">
      <small>${OD.esc(OD.ORG)} · Wariant ${OD.esc(variants[version].label.toLowerCase())}</small>
      <h2>Jak korzystamy z danych</h2>
      ${sections.slice(0, variants[version].length).map(([title, body]) => `<h3>${OD.esc(title)}</h3><p>${OD.esc(body)}</p>`).join('')}
    </article>`;
  const preview = (record) => {
    let version = record?.version || 'standard';
    const canDownload = OD.me().csv && !record?.revoked;
    const foot = record ? `<div class="wfoot"><tf-button variant="ghost" data-action="cancel">Zamknij</tf-button>${canDownload ? '<tf-button variant="primary" data-action="file" icon="download">Pobierz PDF</tf-button>' : ''}</div>` : OD.windowFoot('Wygeneruj PDF');
    const picker = `<tf-select label="Wariant dokumentu">${Object.entries(variants).map(([key, info]) => `<option value="${key}"${key === version ? ' selected' : ''}>${info.label} · ${OD.count(info.length, 'sekcja', 'sekcje', 'sekcji')}</option>`).join('')}</tf-select>`;
    OD.window({
      title: record ? 'Podgląd dokumentu' : 'Generuj dokument RODO', subtitle: record?.id, icon: 'file-text', width: 720,
      body: `${record ? '' : picker}<p class="w-lead">Dane fikcyjne. Przykład z makiety nie jest klauzulą do publikacji.</p><div data-paper>${sample(version)}</div>`, foot,
      mount: (win) => win.querySelector('tf-select')?.addEventListener('change', (e) => {
        version = e.detail.value;
        win.querySelector('[data-paper]').innerHTML = sample(version);
      }),
      action: (act, win) => {
        if (!canDownload || !OD.me().csv || (!record && !OD.me().edit)) return;
        const rows = OD.world().documents;
        const id = record?.id || `DOK-2026-${String(rows.length + 1).padStart(3, '0')}`;
        if (!record) {
          rows.unshift(newRecord(version, id, OD.me().who, OD.now()));
          OD.ui.docs.q = '';
          OD.refresh();
        }
        const bytes = Uint8Array.from(atob(variants[version].file), (c) => c.charCodeAt(0));
        OD.download(new Blob([bytes], { type: 'application/pdf' }), id + '.pdf');
        win.close(true);
        OD.toast('Przygotowano PDF', id);
      },
    });
  };
  const revoke = (record) => OD.window({
    title: 'Unieważnić dokument?', subtitle: record.id, icon: 'file-text',
    body: '<p class="w-lead">Dokument zniknie z listy aktywnych. W historii pozostaną jego treść, data i osoba, która go unieważniła. Zapisane pliki pozostaną na urządzeniu.</p>',
    foot: OD.windowFoot('Unieważnij'),
    action: (act, win) => {
      if (!OD.me().edit || record.revoked) return;
      record.revoked = { by: OD.me().who, at: OD.now() };
      OD.ui.docs.revoked = true;
      win.close(true);
      OD.refresh();
      OD.toast('Unieważniono dokument', record.id, 'info');
    },
  });
  OD.documentsScreen = () => {
    const f = OD.ui.docs;
    const actions = OD.me().edit ? '<tf-button variant="primary" icon="plus" data-generate>Generuj dokument</tf-button>' : OD.readOnly('Tylko podgląd');
    const html = `<div class="page">${OD.backLink()}${OD.sectionHead('dokumenty', actions, 'Przykładowe informacje o przetwarzaniu danych dla użytkowników.')}
      <div class="filters"><tf-searchbox class="f-wide" value="${OD.esc(f.q)}" placeholder="Szukaj po numerze, wariancie lub osobie"></tf-searchbox><tf-toggle ${f.revoked ? 'checked' : ''} label="Pokaż unieważnione"></tf-toggle></div>
      <div class="sumline"></div>
      <tf-table empty-message="Brak dokumentów dla tych filtrów">
        <tf-column key="variant" label="Wariant" renderer="html"></tf-column>
        <tf-column key="author" label="Wygenerowano" renderer="html" hide-below="620"></tf-column>
        <tf-column key="state" label="Status" renderer="html"></tf-column>
        <tf-column key="actions" label="Akcje" renderer="html"></tf-column>
      </tf-table>
    </div>`;
    return { html, mount: (main) => {
      OD.bindSection(main, 'dokumenty');
      const docs = OD.world().documents;
      const table = main.querySelector('tf-table');
      const draw = () => {
        const list = docs.filter((d) => (f.revoked || !d.revoked) && [d.id, variants[d.version].label, OD.who(d.by).name].join(' ').toLowerCase().includes(f.q.trim().toLowerCase()));
        main.querySelector('.sumline').textContent = OD.count(list.length, 'dokument', 'dokumenty', 'dokumentów');
        table.rows = list.map((d) => ({
          id: d.id,
          variant: `<span class="c1">${variants[d.version].label}</span><span class="c2 mono">${d.id}</span>`,
          author: `<span class="c1">${OD.when(d.at)}</span><span class="c2">${OD.esc(OD.who(d.by).name)}</span>`,
          state: d.revoked ? `${OD.chip('Unieważniony', 'neutral')}<span class="c2">${OD.esc(OD.who(d.revoked.by).name)}, ${OD.when(d.revoked.at)}</span>` : OD.chip('Aktywny', 'ok'),
          actions: `<tf-button variant="ghost" size="sm" data-paper-id="${d.id}">Podgląd</tf-button>${OD.me().edit && !d.revoked ? `<tf-button variant="ghost" size="sm" data-revoke="${d.id}">Unieważnij</tf-button>` : ''}`,
        }));
      };
      draw();
      main.querySelector('[data-generate]')?.addEventListener('click', () => preview());
      main.querySelector('tf-searchbox').addEventListener('search', (e) => { f.q = e.detail.value; draw(); });
      main.querySelector('tf-toggle').addEventListener('change', (e) => { f.revoked = e.detail.checked; draw(); });
      const find = (id) => docs.find((d) => d.id === id);
      table.addEventListener('row-click', (e) => preview(find(e.detail.row.id)));
      OD.onCell(table, 'paperId', (id) => preview(find(id)));
      OD.onCell(table, 'revoke', (id) => revoke(find(id)));
    } };
  };
})();
