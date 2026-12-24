const step1 = `<tf-choice-group value="pg" columns="2" aria-label="Rodzaj źródła">
  <tf-choice-card value="pg" icon="database" heading="Baza danych" description="PostgreSQL, Oracle, SQL Server"></tf-choice-card>
  <tf-choice-card value="fhir" icon="heading" heading="System szpitalny" description="FHIR albo HL7"></tf-choice-card>
  <tf-choice-card value="pliki" icon="folder" heading="Folder z plikami" description="CSV, Parquet, JSON"></tf-choice-card>
  <tf-choice-card value="topic" icon="bus" heading="Temat TentaBus" description="Zdarzenia na bieżąco"></tf-choice-card></tf-choice-group>`;
const step2 = `<div class="mu-cols"><tf-input label="Adres" value="serwer-lab.example" style="grid-column:1/-1"></tf-input><tf-input label="Baza" value="wyniki"></tf-input><tf-input label="Port" value="5432"></tf-input></div>
  <tf-select label="Hasło z sejfu" value="k"><option value="k">Laboratorium, tylko odczyt</option></tf-select>`;
const step3 = `<div class="mu-col"><tf-toggle label="Tylko odczyt" checked></tf-toggle><tf-select label="Kto może używać" value="d"><option value="d">Zespół danych</option></tf-select></div>`;
const step4 = `<tf-key-value id="sum"></tf-key-value><tf-alert tone="success" message="Połączenie działa, odpowiedź po 38 ms."></tf-alert>`;
const steps = `<tf-wizard-step name="kind" label="Źródło" heading="Co podłączasz?" hint="Rodzaju nie da się później zmienić.">${step1}</tf-wizard-step>
  <tf-wizard-step name="where" label="Adres" heading="Gdzie to jest?" hint="Hasło bierzemy z sejfu, nie zapisujemy go tutaj.">${step2}</tf-wizard-step>
  <tf-wizard-step name="who" label="Dostęp" heading="Kto może używać?">${step3}</tf-wizard-step>
  <tf-wizard-step name="check" label="Sprawdź" heading="Sprawdź i utwórz" hint="Nic nie zostało jeszcze zapisane.">${step4}</tf-wizard-step>`;
const still = (step, extra = '') => `<div class="mu-stage mu-wizard"><tf-window title="Nowe źródło danych" icon="database" buttons="close" flush width="580" height="432" initial-x="0" initial-y="0"><tf-wizard slot="body" step="${step}" finish-label="Utwórz" ${extra}>${steps}</tf-wizard></tf-window></div>`;
const fit = (box) => { box.querySelector('tf-window').setAttribute('width', String(box.querySelector('.mu-stage').clientWidth)); };
const sum = (box) => { for (const kv of box.querySelectorAll('#sum')) kv.entries = [{ key: 'Rodzaj', value: 'PostgreSQL' }, { key: 'Adres', value: 'serwer-lab.example:5432' }, { key: 'Baza', value: 'wyniki' }, { key: 'Prawo', value: 'Tylko odczyt, Zespół danych' }]; };

export default {
  id: 'kreator', title: 'Kreator',
  boxes: [
    { title: 'Wybór', width: 6, tags: 'tf-wizard, tf-wizard-step', html: still('kind'), mount: fit },
    { title: 'Dane', width: 6, tags: 'tf-wizard-step blocked', html: still('where'), mount(box) { fit(box); box.querySelector('tf-wizard-step[name="where"]').setAttribute('blocked', 'Podaj nazwę użytkownika'); } },
    { title: 'Ostatni krok', width: 6, tags: 'tf-wizard finish-label', html: still('check'), mount(box) { fit(box); sum(box); } },
    { title: 'Na stronie, bez okna', width: 6, tags: 'tf-wizard', html: `<tf-wizard step="who" no-cancel finish-label="Utwórz" class="mu-inwiz">${steps}</tf-wizard>`, mount: sum },
    { title: 'Otwórz naprawdę', width: 12, tags: 'TfWizard.open()', html: '<div class="mu-row"><tf-button variant="primary" icon="plus" id="wz">Nowe źródło danych</tf-button></div>',
      async mount(box) {
        const { TfWizard } = await import('/js/components/tf-wizard.js');
        const wait = () => new Promise((done) => { setTimeout(done, 700); });
        box.querySelector('#wz').addEventListener('click', () => TfWizard.open({ title: 'Nowe źródło danych', icon: 'database', width: 620, finishLabel: 'Utwórz', onStep: ({ from }) => (from === 'where' ? wait() : null), onFinish: wait,
          steps: [{ name: 'kind', label: 'Źródło', heading: 'Co podłączasz?', hint: 'Rodzaju nie da się później zmienić.', body: step1 }, { name: 'where', label: 'Adres', heading: 'Gdzie to jest?', body: step2 }, { name: 'who', label: 'Dostęp', heading: 'Kto może używać?', body: step3 }, { name: 'check', label: 'Sprawdź', heading: 'Sprawdź i utwórz', hint: 'Nic nie zostało jeszcze zapisane.', body: (s) => { queueMicrotask(() => sum(s)); return step4; } }] }));
      } },
  ],
};
