export default {
  id: 'stany', title: 'Stany i postęp',
  boxes: [
    { title: 'Pusty ekran', width: 6, tags: 'tf-empty-state', html: `<tf-empty-state icon="database" title="Nie ma tu jeszcze bucketów" message="Bucket to miejsce na pliki jednego rodzaju, na przykład badania z tomografu."><tf-button variant="primary" icon="plus">Nowy bucket</tf-button></tf-empty-state>` },
    { title: 'Ładowanie', width: 6, tags: 'tf-skeleton, tf-spinner', html: `${[1, 2].map(() => `<div class="mu-row mu-gap-l" style="flex-wrap:nowrap;margin-top:12px"><tf-skeleton variant="circle" width="36" height="36"></tf-skeleton><div style="flex:1"><tf-skeleton variant="text" lines="3"></tf-skeleton></div></div>`).join("")}<div class="mu-row mu-gap-l" style="margin-top:28px;justify-content:center"><tf-spinner size="sm"></tf-spinner><tf-spinner></tf-spinner><tf-spinner size="lg"></tf-spinner><tf-spinner variant="dots"></tf-spinner><tf-spinner variant="bars"></tf-spinner></div>` },
    { title: 'Postęp', width: 6, tags: 'tf-progress-bar', html: `<div class="mu-col"><tf-progress-bar value="64" tone="accent" label="Dopisywanie wierszy"></tf-progress-bar><tf-progress-bar value="92" tone="danger" label="Miejsce na dysku"></tf-progress-bar><tf-progress-bar value="100" tone="success" label="Kopia" size="sm"></tf-progress-bar></div>` },
    { title: 'Kroki', width: 6, tags: 'tf-steps', html: `<ol class="tf-steps"><li class="is-done"><b>System</b></li><li class="is-current" aria-current="step"><b>Adres</b></li><li><b>Dostęp</b></li><li><b>Próba</b></li></ol><p class="mu-note" style="margin-top:14px">Krok zrobiony można otworzyć jeszcze raz, następny dopiero po wypełnieniu tego. Nic nie zapisuje się przed ostatnim.</p>` },
  ],
};
