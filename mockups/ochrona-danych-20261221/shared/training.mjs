// ============ File: training.mjs - Fit a small reproducible text model for the offline mockup on synthetic examples. ============
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import '../classifier.js';

const personal = [
  'Pracownik Jan Malinowski otrzymał wynagrodzenie w wysokości 4900 zł',
  'Nazwisko pracownika Jankowski, pensja zasadnicza 7000 zł',
  'Pensja pracownika za sierpień wyniosła 6300 zł netto',
  'Numer pracownika 171, wypłata za grudzień na konto',
  'Wynagrodzenie pracownika o numerze 42 to 5400 zł',
  'Pracownik numer 31 ma 12 dni urlopu',
  'Karta pracownika, saldo urlopu i wysokość wynagrodzenia',
  'Wniosek urlopowy, Anna Leśna, dział księgowości',
  'Ewidencja urlopów wypoczynkowych, numer pracownika, imię i nazwisko',
  'Lista płac, identyfikator pracownika, przepracowane godziny',
  'Adres domowy pracownika, ulica Kwiatowa numer 13',
  'Miejsce zamieszkania pracownika w kartotece kadrowej',
  'Kandydat na stanowisko, adres zamieszkania, data urodzenia',
  'Umowa o pracę, dane osobowe zatrudnionego, numer ewidencyjny',
  'Dane osobowe klienta, urodzony w Warszawie, nazwisko rodowe',
  'Nazwisko osoby do kontaktu, imię i numer telefonu służbowego',
  'Imię i nazwisko klienta oraz jego numer dowodu osobistego',
  'Klientka podała nazwisko i domowy adres do wysyłki',
  'Kontakt do klienta, telefon komórkowy i adres poczty',
  'Dane kontaktowe osoby podpisującej umowę',
  'Osoba do kontaktu w sprawie umowy, Katarzyna Szara',
  'Załącznik do umowy zawiera nazwiska i numery PESEL pracowników',
  'Osoba upoważniona, miejsce zamieszkania, podpis i data urodzenia',
  'Obsługa zgłoszenia, numer telefonu klienta i adres zamieszkania',
  'Nazwisko posiadacza rachunku bankowego, numer klienta',
  'Dokument wystawiony na dane osoby fizycznej, adres domowy',
  'Karta pacjenta 1234, data urodzenia, płeć, adres',
  'Kandydat numer 51, życiorys i przebieg zatrudnienia',
  'Podpisano w imieniu firmy, Marek Drzewny',
  'Osoba odpowiedzialna za projekt, Aleksandra Biała',
];
const neutral = [
  'Instrukcja montażu pompy obiegowej w obudowie',
  'Przed uruchomieniem pompy sprawdź stan filtra',
  'Instrukcja techniczna, filtr należy wymieniać co 6 miesięcy',
  'Wymiana filtra co 30 dni pracy pompy',
  'Pompa musi być wyłączona przed wymianą filtra',
  'Przed montażem odłącz urządzenie od zasilania',
  'Moc silnika 11 kW przy napięciu 400 V',
  'Maksymalna temperatura robocza wynosi 80 stopni',
  'Parametry techniczne urządzenia, wymiary, masa i ciśnienie',
  'Dopuszczalny zakres temperatur pracy od 5 do 40 stopni',
  'Specyfikacja techniczna urządzenia, rozmiar i kolor obudowy',
  'Wyłącz zasilanie i zdejmij pokrywę obudowy',
  'Zamontuj śruby i dokręć nakrętki mocujące',
  'Katalog części zamiennych, typ i liczba sztuk',
  'Cennik części zamiennych do urządzenia',
  'Uszczelka gumowa, cena jednostkowa 20 zł za sztukę',
  'Cennik usług serwisowych, stawka za godzinę pracy',
  'Zakres obowiązywania cennika usług od 1 maja',
  'Cena przeglądu okresowego wynosi 250 zł netto',
  'Regulamin serwisu przewiduje okres gwarancji 24 miesiące',
  'Czas reakcji serwisu na awarię krytyczną wynosi cztery godziny',
  'Gwarancja na części obejmuje okres dwóch lat od montażu',
  'Ogólne warunki świadczenia usług serwisowych',
  'Harmonogram przeglądów technicznych i terminy konserwacji',
  'Procedura restartu aplikacji po awarii',
  'Przed aktualizacją systemu wykonaj kopię zapasową',
  'Wersja oprogramowania i lista zmian technicznych',
  'Opis działania maszyny i instrukcja obsługi',
  'Wykaz materiałów budowlanych, ilość i jednostka',
  'Raport zużycia energii elektrycznej w budynku',
];

export function fitTextModel() {
  const rows = [neutral, personal].flatMap((set, label) => set.map((s) => ({
    features: globalThis.OD.textFeatures(s).features, label,
  })));
  const coefficients = new Map(rows.flatMap((r) => r.features.map((f) => [f, 0])));
  let bias = 0;
  // Batch logistic regression with L2 regularisation. Never train on anything a viewer enters.
  for (let epoch = 0; epoch < 300; epoch++) {
    const gradient = new Map([...coefficients].map(([f, w]) => [f, -0.07 * w]));
    let delta = 0;
    for (const { features, label } of rows) {
      const logit = features.reduce((sum, f) => sum + coefficients.get(f), bias);
      const error = label - 1 / (1 + Math.exp(-logit));
      delta += error;
      for (const f of features) gradient.set(f, gradient.get(f) + error);
    }
    for (const [f, g] of gradient) coefficients.set(f, coefficients.get(f) + g * 0.075);
    bias += delta * 0.03;
  }
  const weights = Object.fromEntries([...coefficients].map(([f, w]) => [f, Number(w.toFixed(5))]));
  const model = { examples: rows.length, weights, bias: Number(bias.toFixed(5)) };
  const sha = createHash('sha256').update(JSON.stringify(model)).update(readFileSync(join(import.meta.dir, '..', 'classifier.js'))).digest('hex');
  return { ...model, sha };
}
