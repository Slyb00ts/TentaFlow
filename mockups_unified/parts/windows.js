const stage = (inner, height) => `<div class="mu-stage" style="height:${height}px">${inner}</div>`;
const form = `<div class="mu-col"><tf-input label="Nazwa" value="Badania z poradni"></tf-input>
  <div class="mu-cols"><tf-select label="Kto ma dostęp" value="t"><option value="t">Zespół danych</option></tf-select><tf-input label="Limit miejsca" value="2" suffix="TB"></tf-input></div>
  <tf-toggle label="Dane osobowe" checked></tf-toggle></div>`;

export default {
  id: 'okna', title: 'Okna',
  boxes: [
    { title: 'Okno z formularzem', width: 6, tags: 'tf-window', html: stage(`<tf-window title="Nowy bucket" icon="database" buttons="close" width="440" height="372" initial-x="53" initial-y="20"><div slot="body">${form}</div><div slot="footer"><tf-button variant="ghost">Anuluj</tf-button><tf-button variant="primary">Utwórz</tf-button></div></tf-window>`, 412) },
    { title: 'Potwierdzenie', width: 6, tags: 'tf-window, TfWindow.confirm()', html: stage(`<tf-window title="Usunąć tabelę badania?" buttons="close" width="400" height="180" initial-x="73" initial-y="110"><div slot="body"><p style="margin:0;color:var(--tf-text-2)">Zniknie 12,4 mln wierszy i dostęp 4 osób. Przez 7 dni da się ją przywrócić z kopii.</p></div><div slot="footer"><tf-button variant="ghost">Anuluj</tf-button><tf-button variant="danger-solid">Usuń tabelę</tf-button></div></tf-window>`, 412) },
    { title: 'Otwórz naprawdę', width: 12, tags: 'TfWindow, TfModal, tf-command-palette, tf-share-dialog', html: `<div class="mu-row"><tf-button variant="secondary" id="w1">Okno</tf-button><tf-button variant="secondary" id="w2">Potwierdzenie</tf-button><tf-button variant="secondary" id="w3">Kreator</tf-button><tf-button variant="secondary" id="w4">Panel z boku</tf-button><tf-button variant="secondary" id="w5">Panel od dołu</tf-button><tf-button variant="secondary" id="w6">Paleta poleceń</tf-button><tf-button variant="secondary" id="w7">Udostępnij</tf-button></div>`,
      async mount(box) {
        const { TfWindow } = await import('/js/components/tf-window.js');
        const on = (id, run) => box.querySelector(id).addEventListener('click', run);
        const actions = [{ label: 'Anuluj', variant: 'ghost', action: 'cancel' }, { label: 'Utwórz', variant: 'primary', action: 'ok' }];
        on('#w1', () => TfWindow.open({ title: 'Nowy bucket', icon: 'database', width: 460, body: form, actions }));
        on('#w2', () => TfWindow.confirm({ title: 'Usunąć tabelę badania?', body: 'Zniknie 12,4 mln wierszy i dostęp 4 osób. Przez 7 dni da się ją przywrócić z kopii.', confirmLabel: 'Usuń tabelę', confirmVariant: 'danger-solid' }));
        on('#w3', () => TfWindow.open({ title: 'Nowe połączenie', icon: 'link', width: 640, body: wizard, actions: [{ label: 'Wstecz', variant: 'ghost', action: 'cancel' }, { label: 'Dalej', variant: 'primary', action: 'ok' }] }));
        const drawer = (variant) => { const m = document.createElement('tf-modal'); m.setAttribute('variant', variant); m.setAttribute('title', 'badania'); m.setAttribute('subtitle', 'Tabela w zbiorze onkologia'); m.innerHTML = `<div slot="body">${form}</div>`; document.body.append(m); m.setAttribute('open', ''); m.addEventListener('close', () => m.remove()); };
        on('#w4', () => drawer('drawer-right'));
        on('#w5', () => drawer('drawer-bottom'));
        on('#w6', async () => { const { TfCommandPalette } = await import('/js/components/tf-command-palette.js'); const { registerPaletteProvider } = await import('/js/lib/palette-registry.js'); if (!document.querySelector('tf-command-palette')) { document.body.append(document.createElement('tf-command-palette')); registerPaletteProvider('mockup', { id: 'places', label: 'Miejsca', run() {}, items: () => [{ id: '1', title: 'Tabele i zapytania', subtitle: 'Aplikacja', icon: 'table' }, { id: '2', title: 'Magazyn danych', subtitle: 'Aplikacja', icon: 'database' }, { id: '3', title: 'badania', subtitle: 'Tabela w zbiorze onkologia', icon: 'table' }] }); } TfCommandPalette.open(); });
        on('#w7', async () => { await import('/js/components/tf-share-dialog.js'); const d = document.createElement('tf-share-dialog'); document.body.append(d); d.model = { requestId: 'r1', revision: 1, target: 'table', targetId: 't1', mode: 'share', title: 'badania', canProjects: true, canOrg: true, direct: [{ kind: 'user', id: 'u1', name: 'Marek Nowak', role: 'Radiologia', access: 'read' }] }; });
      } },
  ],
};

const wizard = `<div class="mu-col"><ol class="tf-steps"><li class="is-done"><b>System</b></li><li class="is-current" aria-current="step"><b>Adres</b></li><li><b>Dostęp</b></li><li><b>Próba</b></li></ol>
  <tf-input label="Adres" value="https://rejestr.example/api"></tf-input><tf-select label="Sposób logowania" value="k"><option value="k">Klucz z sejfu</option></tf-select><tf-alert tone="info" message="Adres sprawdzimy w ostatnim kroku, nic jeszcze nie zapisujemy."></tf-alert></div>`;
