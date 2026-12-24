export default {
  id: 'przyciski', title: 'Przyciski',
  boxes: [
    { title: 'Rodzaje', width: 7, tags: 'tf-button', html: `
      <div class="mu-row"><tf-button variant="primary" icon="play">Uruchom</tf-button><tf-button variant="secondary">Zapisz</tf-button><tf-button variant="outline" icon="download">Pobierz</tf-button><tf-button variant="ghost">Anuluj</tf-button><tf-button variant="success" icon="check">Zatwierdź</tf-button></div>
      <div class="mu-row"><tf-button variant="danger" icon="trash">Usuń</tf-button><tf-button variant="danger-outline">Odłącz</tf-button><tf-button variant="danger-solid">Usuń na stałe</tf-button><tf-button variant="link">Zobacz wszystkie</tf-button></div>
      <div class="mu-row"><tf-button variant="primary" disabled>Uruchom</tf-button><tf-button variant="secondary" disabled>Zapisz</tf-button><tf-button variant="ghost" disabled>Anuluj</tf-button></div>` },
    { title: 'Wielkości', width: 5, tags: 'size, icon', html: `
      <div class="mu-row"><tf-button variant="primary" size="lg" icon="plus">Duży</tf-button><tf-button variant="secondary" size="lg">Duży</tf-button></div>
      <div class="mu-row"><tf-button variant="primary" icon="plus">Zwykły</tf-button><tf-button variant="secondary">Zwykły</tf-button><tf-button variant="secondary" icon="settings" aria-label="Ustawienia"></tf-button><tf-button variant="ghost" icon="more" aria-label="Więcej"></tf-button></div>
      <div class="mu-row"><tf-button variant="primary" size="sm" icon="plus">Mały</tf-button><tf-button variant="secondary" size="sm">Mały</tf-button><tf-button variant="secondary" size="sm" icon="refresh" aria-label="Odśwież"></tf-button><tf-button variant="ghost" size="sm" icon="x" aria-label="Zamknij"></tf-button></div>` },
    { title: 'Pasek nad tabelą', width: 7, tags: 'tf-button-group, tf-toolbar', html: `
      <div class="tf-toolbar"><tf-searchbox placeholder="Szukaj w tabeli" style="max-width:220px"></tf-searchbox><tf-button variant="secondary" icon="filter">Filtry</tf-button><span class="tf-toolbar-spacer"></span><tf-button variant="secondary" icon="download">Pobierz</tf-button><tf-button variant="primary" icon="plus">Nowy wiersz</tf-button></div><p class="mu-note" style="margin-top:12px">Wszystko w jednym rzędzie ma tę samą wysokość. Na ekranie jest najwyżej jeden główny przycisk.</p>` },
    { title: 'Z długim napisem i z ikoną u góry', width: 5, tags: 'wrap, icon-position="top"', html: `
      <div class="mu-row"><tf-button variant="secondary" wrap style="max-width:210px">Pokaż zapisane pliki, największe załączniki i wolne miejsce</tf-button><tf-button variant="ghost" icon="inbox" icon-position="top">Praca</tf-button><tf-button variant="ghost" icon="chat" icon-position="top">Rozmowa</tf-button></div>` },
  ],
};
