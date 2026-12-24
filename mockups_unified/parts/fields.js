const PEOPLE = [
  { value: 'ak', label: 'Anna Kowalska', description: 'Zespół danych' }, { value: 'mn', label: 'Marek Nowak', description: 'Radiologia' },
  { value: 'pz', label: 'Paweł Zieliński', description: 'Pracownia tomografii' }, { value: 'ew', label: 'Ewa Wiśniewska', description: 'Onkologia' },
];

export default {
  id: 'pola', title: 'Pola',
  boxes: [
    { title: 'Pole tekstowe', width: 8, tags: 'tf-input', html: `<div class="mu-cols">
      <tf-input label="Nazwa" value="Badania z poradni" hint="Widzą ją wszyscy z dostępem"></tf-input>
      <tf-input label="Adres" placeholder="np. https://rejestr.example" required></tf-input>
      <tf-input label="Limit miejsca" value="120" suffix="TB" error="To więcej niż limit całego magazynu"></tf-input>
      <tf-input label="Szukaj" icon="search" placeholder="Pacjent, badanie, lekarz"></tf-input>
      <tf-input label="Kopie" type="number" stepper min="1" max="5" value="3"></tf-input>
      <tf-input label="Kwota" prefix="zł" value="1 250,00"></tf-input>
      <tf-input label="Hasło" type="password" value="tajne-haslo"></tf-input>
      <tf-input label="Identyfikator" value="ds-2026-0042" readonly></tf-input>
      <tf-input label="Serwer" value="serwer-1" disabled></tf-input></div>` },
    { title: 'Lista wyboru i dłuższy tekst', width: 4, tags: 'tf-select, tf-textarea', html: `<div class="mu-col">
      <tf-select label="Kto ma dostęp" value="team"><option value="team">Zespół danych</option><option value="all">Cała organizacja</option><option value="me">Tylko ja</option></tf-select>
      <tf-select prefix="Oddział" dot="ok" value="rad" aria-label="Oddział"><option value="rad">Radiologia</option><option value="onk">Onkologia</option></tf-select>
      <tf-textarea label="Opis" rows="3" placeholder="Co jest w tym zbiorze" hint="Najwyżej 500 znaków"></tf-textarea></div>` },
    { title: 'Szukanie i suwak', width: 4, tags: 'tf-searchbox, tf-slider', html: `<div class="mu-col"><tf-searchbox placeholder="Szukaj w całym programie" shortcut="Mod+K"></tf-searchbox><tf-slider min="0" max="100" value="68" step="1" aria-label="Pewność"></tf-slider><tf-slider min="0" max="10" value="3" step="1" aria-label="Wątki"></tf-slider></div>` },
    { title: 'Wybór z podpowiedzią', width: 4, tags: 'tf-combobox, tf-multiselect', html: `<div class="mu-col"><tf-combobox id="cb" label="Osoba odpowiedzialna" placeholder="Wpisz nazwisko" choice clearable value="Anna Kowalska"></tf-combobox><tf-multiselect id="ms" label="Oddziały" placeholder="Wybierz oddziały"></tf-multiselect></div>`,
      mount(box) {
        box.querySelector('#cb').options = PEOPLE;
        const ms = box.querySelector('#ms');
        ms.options = ['Radiologia', 'Onkologia', 'Kardiologia', 'Chirurgia', 'Pediatria'].map((label) => ({ value: label, label }));
        ms.value = ['Radiologia', 'Onkologia'];
      } },
    { title: 'Wiele wartości', width: 4, tags: 'tf-tag-input, tf-mention-input', html: `<div class="mu-col"><tf-tag-input id="tags" placeholder="Dodaj etykietę"></tf-tag-input><tf-mention-input id="men" placeholder="Napisz komentarz, @ wskazuje osobę"></tf-mention-input></div>`,
      mount(box) { box.querySelector('#tags').tags = ['tomografia', 'dawki']; box.querySelector('#men').suggestions = PEOPLE.map((p) => ({ id: p.value, label: p.label })); } },
    { title: 'Pary nazwa i wartość', width: 6, tags: 'tf-keyvalue-editor', html: `<tf-keyvalue-editor id="kve" label="Nagłówki" key-placeholder="Nazwa" value-placeholder="Wartość" add-label="Dodaj nagłówek" remove-label="Usuń"></tf-keyvalue-editor>`,
      mount(box) { box.querySelector('#kve').value = { 'content-type': 'text/csv', 'x-oddzial': 'radiologia', 'x-okres': '2026-12' }; } },
    { title: 'Data, kod, kolor', width: 6, tags: 'tf-date-field, tf-pin-input, tf-color-input', html: `<div class="mu-cols"><tf-date-field label="Od kiedy" value="2026-12-24"></tf-date-field><tf-date-field label="Do kiedy" value="" error="Podaj dzień"></tf-date-field><tf-color-input label="Kolor oddziału" value="#14b8a6"></tf-color-input><div><span class="tf-label">Kod z drugiego serwera</span><tf-pin-input length="6" group-size="3"></tf-pin-input></div></div>` },
  ],
};
