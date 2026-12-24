const MB = 1024 * 1024;
export default {
  id: 'pliki', title: 'Pliki i wgrywanie',
  boxes: [
    { title: 'Wgrywanie', width: 6, tags: 'tf-file-input + tf-upload-list', html: `<tf-file-input label="Przeciągnij pliki albo wybierz" hint="CSV lub Parquet, do 2 GB" icon="upload" multiple></tf-file-input><tf-upload-list id="up1"></tf-upload-list>`,
      mount(b) { b.querySelector('#up1').items = [
        { id: 1, name: 'dawki-2026-12.parquet', size: 48 * MB, sent: 31 * MB, speed: 3.2 * MB, state: 'sending' },
        { id: 2, name: 'pacjenci-pseudonimy.csv', size: 12.4 * MB, sent: 12.4 * MB, state: 'done', note: '41 208 wierszy' },
        { id: 3, name: 'aparaty.xlsx', size: 0.8 * MB, state: 'error', error: 'Arkusz 2 nie ma nagłówków kolumn' }]; } },
    { title: 'Folder, wiele plików', width: 6, tags: 'tf-upload-list summary', html: `<tf-upload-list id="up2" summary></tf-upload-list>`,
      mount(b) { b.querySelector('#up2').items = [
        { id: 1, name: 'model-00001-of-00003.safetensors', size: 4900 * MB, sent: 4900 * MB, state: 'done' },
        { id: 2, name: 'model-00002-of-00003.safetensors', size: 4900 * MB, sent: 2100 * MB, speed: 112 * MB, state: 'sending' },
        { id: 3, name: 'model-00003-of-00003.safetensors', size: 3700 * MB, state: 'waiting' },
        { id: 4, name: 'tokenizer.json', size: 7 * MB, sent: 7 * MB, state: 'checking' }]; } },
    { title: 'Obraz', width: 6, tags: 'tf-picture', html: '<tf-picture></tf-picture>' },
    { title: 'Jeden plik w formularzu', width: 6, tags: 'tf-file-input', html: `<div class="mu-col"><tf-input label="Nazwa" value="Certyfikat serwera"></tf-input><tf-file-input label="Wybierz plik certyfikatu" hint="PEM albo CRT"></tf-file-input></div>` },
  ],
};
