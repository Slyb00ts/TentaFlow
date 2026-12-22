// ============ File: classifier.js - Run the offline Polish text demonstration on content alone. ============
(() => {
  const OD = (globalThis.OD ||= {});
  const names = new Set(('adam agata agnieszka aleksandra aleksander alicja andrzej anna antoni barbara beata bogdan daniel dawid dominik dorota elżbieta ewa filip grzegorz halina henryk igor irena jakub jan jana janina janusz joanna józef julia kamila karol karolina katarzyna kazimierz krystyna krzysztof leszek magdalena maja marek maria marcin marta mateusz michał monika natalia olga paweł piotr piotra robert sylwia szymon teresa tomasz wojciech zbigniew zofia zuzanna łukasz świętosław').split(' '));
  const signals = [
    ['adres e-mail', /[\p{L}\d._%+-]+@[\p{L}\d.-]+\.[\p{L}]{2,}/u],
    ['numer telefonu', /(?:^|[^\d])(?:\+?48[ .-]?)?(?:\d{3}[ .-]?\d{3}[ .-]?\d{3}|\(?\d{2}\)?[ .-]\d{3}[ .-]\d{2}[ .-]\d{2})(?!\d)/],
    ['identyfikator 11-cyfrowy', /(?:^|[^\d])\d{11}(?!\d)/],
    ['numer rachunku', /(?:^|[^\d])(?:PL\s*)?\d{2}(?:\s?\d{4}){6}(?!\d)/i],
    ['dokument tożsamości', /(?:^|\s)[A-Z]{3}\s?\d{6}\b/],
    ['adres pocztowy', /(?:\bul\.|\bulica\b|\baleja\b)\s+[\p{L}\d .'-]{2,65}\s\d{1,5}|\b\d{2}-\d{3}\s+\p{Lu}\p{Ll}{2,}/u],
  ];
  const words = (value) => value.normalize('NFC').match(/[\p{L}]+|\d+/gu) || [];
  const stem = (word) => /^\d+$/.test(word) ? '<liczba>' : word.toLowerCase().slice(0, 5);
  // Training and inference share tokenisation and features. No file or folder name is available here.
  OD.textFeatures = (value) => {
    const tokens = words(value);
    const features = new Set();
    let proper = false;
    tokens.forEach((word, i) => {
      if (word.length > 1 || /^\d/.test(word)) features.add(stem(word));
      const next = tokens[i + 1];
      if (!next) return;
      if (names.has(word.toLowerCase()) && /^\p{L}{2,}$/u.test(next) && !/^(?:ma|do|od|na|we|lub|jest|oraz|się|nr|to)$/i.test(next)) {
        features.add('<imię-nazwisko>');
        proper = true;
      }
      if (/^\p{Lu}\p{Ll}+/u.test(word) && /^\p{Lu}\p{Ll}+/u.test(next)) features.add('<dwa-słowa>');
    });
    if (tokens.some((s) => /^\d{2,}$/.test(s))) features.add('<wartość>');
    return { features: [...features], proper, count: tokens.length };
  };

  const classifyPart = (part) => {
    const { features, proper, count } = OD.textFeatures(part);
    const weights = OD.fileModel.weights;
    let score = OD.fileModel.bias;
    let known = 0;
    for (const f of features) {
      if (!Object.hasOwn(weights, f)) continue;
      score += weights[f];
      if (!f.startsWith('<')) known++;
    }
    let reason;
    const labels = [];
    for (const [label, pattern] of signals) {
      const match = pattern.exec(part);
      if (!match) continue;
      const prefix = part.slice(Math.max(0, match.index - 48), match.index + 1);
      const code = /(?:numer|nr|kod|id|symbol)\s+(?:części|seryjn|katalogow|urządzeni|produkt|zamówieni|towaru|maszyn|faktur|materiał)[\p{L}]*[\s:#=-]*$/iu.test(prefix);
      const barePhone = label === 'numer telefonu' && /^\d{9}$/.test(match[0].trim()) &&
        !/(?:telefon|tel\.?|komórk|zadzwoń|kontakt|infolini|mobile)/iu.test(part);
      const bareId = label === 'identyfikator 11-cyfrowy' && !/pesel/iu.test(part);
      if (code || barePhone || bareId) {
        reason = 'Numer bez jednoznacznego powiązania z osobą';
        continue;
      }
      labels.push(label);
    }
    if (proper) labels.push('możliwe imię i nazwisko');
    if (labels.length) return { value: 'tak', labels, method: 'model i reguły' };
    const flag = /(?:pesel|nazwisk|wynagrodzeni|pensj|pracowni|zamieszkania|obywatel|urodz[oi]|telefon|kontaktow|pacjent|kandydat|legitymacj|urlop|e-?mail|rachunk|osobow|adres\s|dow[oó]d osob)/iu.test(part);
    // Generic templates and policy text can share vocabulary with the records they describe.
    if (flag && /(?:zasad[ay]|regulamin|procedur|instrukcj|ustawa|wzór|szablon|formularz|polityk)/iu.test(part)) {
      reason = 'Ogólny opis lub wzór dokumentu bez wyraźnych danych konkretnej osoby';
    }
    if (reason) return { value: 'brak', labels: [], method: 'model i reguły', reason };
    if (score >= 1.65 && known >= 2 && count >= 3) {
      if (/(?:pracowni|zatrudnio|kadrow)/iu.test(part)) labels.push('dane pracownika');
      if (/(?:wynagrodzeni|pensj|wypłat|lista płac)/iu.test(part)) labels.push('wynagrodzenie');
      if (/(?:klient|kontrahen)/iu.test(part)) labels.push('dane klienta');
      if (/(?:zamieszkania|adres domow)/iu.test(part)) labels.push('adres zamieszkania');
      if (/(?:urodz[oi])/iu.test(part)) labels.push('informacje o urodzeniu');
      if (/(?:nazwisk)/iu.test(part)) labels.push('nazwisko');
      if (!labels.length) labels.push('informacje dotyczące osoby');
      return { value: 'tak', labels, method: 'model' };
    }
    // A lack of positive matches is insufficient evidence for the negative class.
    if (!flag && score <= -1.6 && known >= 2 && count >= 3 && !features.includes('<dwa-słowa>')) {
      return { value: 'nie', labels: [], method: 'model' };
    }
    return { value: 'brak', labels: [], method: 'model' };
  };

  OD.classifyText = (content) => {
    const text = content.trim().normalize('NFC');
    if (!text || /[\u0000\ufffd]/u.test(text)) return { value: 'brak', stage: 'unread', labels: [], parts: 0 };
    const segments = [];
    // Bounded windows keep a late positive passage visible even in a long technical document.
    for (const line of text.split(/\r?\n+|(?<!\bul\.)(?<!\bal\.)(?<=[.!?])\s+(?=\p{Lu})/u)) {
      if (!line.trim()) continue;
      for (let start = 0; start < line.length; start += 400) {
        segments.push(classifyPart(line.slice(start, start + 480)));
        if (start + 480 >= line.length) break;
      }
    }
    const first = segments.find((s) => s.value === 'tak');
    const unresolved = segments.some((s) => s.value === 'brak');
    const reason = segments.find((s) => s.reason)?.reason;
    const value = first ? 'tak' : unresolved || !segments.length ? 'brak' : 'nie';
    const labels = [...new Set(segments.flatMap((s) => s.labels))];
    const method = segments.some((s) => s.method === 'model i reguły') ? 'model i reguły' : 'model';
    return { value, labels, method, parts: segments.length, stage: value === 'brak' ? 'review' : 'done',
      ...(value === 'brak' && reason ? { reason } : {}) };
  };
})();
