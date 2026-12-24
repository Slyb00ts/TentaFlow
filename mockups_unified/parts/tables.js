const rows = [
  { d: '2026-12-24 13:58', p: 'P-02418', r: { status: 'accent', label: 'TK' }, m: '8,4', w: 14, l: 'dr K. Wójcik', s: { status: 'ok', label: 'opisane', dot: true } },
  { d: '2026-12-24 13:41', p: 'P-01977', r: { status: 'accent', label: 'TK' }, m: '11,2', w: 21, l: 'dr M. Zielińska', s: { status: 'info', label: 'czeka', dot: true } },
  { d: '2026-12-24 13:33', p: 'P-03302', r: { status: 'info', label: 'MR' }, m: 'brak', w: 9, l: 'dr T. Wrona', s: { status: 'ok', label: 'opisane', dot: true } },
  { d: '2026-12-24 13:17', p: 'P-02871', r: { status: 'accent', label: 'TK' }, m: '24,9', w: 33, l: 'dr K. Wójcik', s: { status: 'err', label: 'za duża dawka', dot: true } },
  { d: '2026-12-24 12:54', p: 'P-04110', r: { status: 'info', label: 'MR' }, m: 'brak', w: 12, l: 'dr T. Wrona', s: { status: 'warn', label: 'do poprawy', dot: true } },
];
const columns = `<tf-column key="d" label="Data" sortable renderer="text"></tf-column><tf-column key="p" label="Pacjent"></tf-column><tf-column key="r" label="Rodzaj" renderer="chip"></tf-column><tf-column key="m" label="Dawka, mGy" align="num" sortable></tf-column><tf-column key="w" label="Minuty" align="num" sortable></tf-column><tf-column key="l" label="Lekarz"></tf-column><tf-column key="s" label="Stan" renderer="chip"></tf-column>`;
const NAMES = { more: 'Więcej', download: 'Pobierz' };
const actions = (...icons) => { const box = document.createElement('span'); box.className = 'tf-table__row-actions'; box.innerHTML = icons.map((icon) => `<tf-button variant="ghost" size="sm" icon="${icon}" aria-label="${NAMES[icon]}"></tf-button>`).join(''); return box; };
export default {
  id: 'tabele', title: 'Tabele',
  boxes: [
    { title: 'Tabela z danymi', width: 12, tags: 'tf-table sortable selectable', html: `<tf-table id="t1" sortable selectable page-size="5" total="12418" page="1">${columns}</tf-table>`, mount(box) { const t = box.querySelector('#t1'); t.rows = rows.map((r, i) => ({ ...r, _selected: i === 1 })); t.rowActions = () => actions('more'); } },
    { title: 'Gęsta', width: 7, tags: 'density="compact"', html: `<tf-table id="t2" density="compact" sortable>${columns}</tf-table>`, mount(box) { box.querySelector('#t2').rows = rows; } },
    { title: 'Bez wierszy', width: 5, tags: 'empty-message', html: `<tf-table id="t3" empty-message="Nic nie pasuje do filtrów">${columns.replace(/<tf-column key="[dwl]".*?<\/tf-column>/g, '')}</tf-table>`, mount(box) { box.querySelector('#t3').rows = []; } },
    { title: 'Lista z opisem i działaniami', width: 12, tags: 'variant="list"', html: `<tf-table id="t4" variant="list"><tf-column key="n" label="Nazwa" renderer="html" fill></tf-column><tf-column key="o" label="Właściciel"></tf-column><tf-column key="z" label="Ostatni zapis"></tf-column><tf-column key="s" label="Stan" renderer="chip"></tf-column></tf-table>`,
      mount(box) { const lead = (icon, name, sub) => `<div class="tf-table__lead"><tf-tile size="sm" icon="${icon}"></tf-tile><div><div class="tf-table__lead-title">${name}</div><div class="tf-table__cell-sub">${sub}</div></div></div>`; const t = box.querySelector('#t4'); t.rows = [{ n: lead('database', 'badania-tk', '7,1 TB, 41 tys. obiektów'), o: 'Radiologia', z: '3 min temu', s: { status: 'ok', label: 'działa', dot: true } }, { n: lead('database', 'raporty', '12 GB, 2 tys. obiektów'), o: 'Zespół danych', z: 'wczoraj', s: { status: 'ok', label: 'działa', dot: true } }, { n: lead('database', 'archiwum-2024', '3,4 TB, tylko odczyt'), o: 'Administracja', z: '2.03.2026', s: { status: 'info', label: 'tylko odczyt', dot: true } }]; t.rowActions = () => actions('download', 'more'); } },
  ],
};
