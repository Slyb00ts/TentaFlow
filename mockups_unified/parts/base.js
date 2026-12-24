const swatch = (name, value, note = '') => `<div class="mu-swatch"><i style="background:${value}"></i><b>${name}</b>${note}</div>`;

export default {
  id: 'podstawy', title: 'Podstawy',
  boxes: [
    { title: 'Tła, linie i tekst', width: 12, tags: '--tf-bg … --tf-text-3', html: `<div class="mu-row" style="align-items:start">
      ${swatch('Tło', 'var(--tf-bg)')}${swatch('Panel', 'var(--tf-bg-2)')}${swatch('Karta', 'var(--tf-bg-card)')}${swatch('Najechanie', 'var(--tf-bg-card-hover)')}${swatch('Pole', 'var(--tf-bg-input)')}${swatch('Linia', 'var(--tf-border)')}${swatch('Linia pola', 'var(--tf-border-hover)')}${swatch('Podpis', 'var(--tf-text-3)')}${swatch('Opis', 'var(--tf-text-2)')}${swatch('Tekst', 'var(--tf-text)')}</div>` },
    { title: 'Akcja i stany', width: 7, tags: '--tf-gradient-accent, --tf-success …', html: `<div class="mu-row" style="align-items:start">
      ${swatch('Główna akcja', 'var(--tf-gradient-accent)')}${swatch('Zaznaczenie', 'var(--tf-accent-tint-strong)')}${swatch('W porządku', 'var(--tf-success)')}${swatch('Uwaga', 'var(--tf-warning)')}${swatch('Błąd', 'var(--tf-danger)')}${swatch('Trwa', 'var(--tf-info)')}</div>` },
    { title: 'Rodziny aplikacji', width: 5, tags: 'data-family', html: `<div class="mu-row" style="align-items:start">${[['work', 'Praca', 'briefcase'], ['data', 'Dane', 'database'], ['ai', 'AI', 'brain'], ['flows', 'Przepływy', 'workflow'], ['admin', 'Zarządzanie', 'users']].map(([f, n, i]) => `<div class="mu-swatch" data-family="${f}" style="flex:1 1 60px;text-align:center"><tf-tile icon="${i}"></tf-tile><b style="margin-top:6px">${n}</b></div>`).join('')}</div>` },
    { title: 'Pismo', width: 12, tags: '--tf-font-*', html: `<div class="mu-row mu-gap-l" style="align-items:baseline">
      <span style="font:var(--tf-font-display)">223,7 mln</span><span style="font:var(--tf-font-title)">Tytuł ekranu</span><span style="font:var(--tf-font-head)">Nagłówek części</span><span style="font:var(--tf-font-body)">Tekst i przyciski, 13</span><span style="font:var(--tf-font-small);color:var(--tf-text-2)">Podpis i podpowiedź, 12</span><span style="font:var(--tf-font-tiny);color:var(--tf-text-3)">Znaczek, 11</span></div>` },
  ],
};
