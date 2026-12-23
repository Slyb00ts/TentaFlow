// ===== File: s03-hear.js - S03 Głos: what a spoken sentence means (window.HEAR) =====
// Mockup only: a few rules stand in for the speech model and the language model, so typed and sample sentences really fill the fields.
(function () {
  'use strict';
  const MAP = { ą: 'a', ć: 'c', ę: 'e', ł: 'l', ń: 'n', ó: 'o', ś: 's', ź: 'z', ż: 'z' };
  const fold = s => String(s).toLowerCase().replace(/[ąćęłńóśźż]/g, c => MAP[c]);
  const TODAY = new Date(2026, 11, 3), iso = d => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`, plus = n => { const d = new Date(TODAY); d.setDate(d.getDate() + n); return iso(d); };
  const ONES = { jeden: 1, jedna: 1, dwa: 2, dwie: 2, trzy: 3, cztery: 4, piec: 5, szesc: 6, siedem: 7, osiem: 8, dziewiec: 9, dziesiec: 10, jedenascie: 11, dwanascie: 12, pietnascie: 15, dwadziescia: 20, trzydziesci: 30, czterdziesci: 40, piecdziesiat: 50, szescdziesiat: 60, siedemdziesiat: 70, osiemdziesiat: 80, dziewiecdziesiat: 90, sto: 100, dwiescie: 200, trzysta: 300, czterysta: 400, piecset: 500, szescset: 600, siedemset: 700, osiemset: 800, dziewiecset: 900 };
  const MONTHS = ['stycz', 'lut', 'mar', 'kwie', 'maj', 'czerw', 'lip', 'sierp', 'wrze', 'paz', 'listop', 'grud'], DAYS = ['niedziel', 'poniedzial', 'wtor', 'srod', 'czwart', 'piat', 'sobot'];

  function number(text) {
    const f = fold(text).replace(/(\d)\s+(?=\d{3}\b)/g, '$1'), words = f.match(/[a-z]+|\d+(?:[.,]\d+)?/g) || []; let sum = 0, part = 0, any = false;
    words.forEach(w => {
      if (/^\d/.test(w)) { part += +w.replace(',', '.'); any = true; } else if (ONES[w]) { part += ONES[w]; any = true; } else if (w === 'poltora') { part += 1.5; any = true; } else if (/^(tys|tysi)/.test(w)) { sum += (part || 1) * 1e3; part = 0; any = true; } else if (/^(mln|milion)/.test(w)) { sum += (part || 1) * 1e6; part = 0; any = true; }
    });
    return any ? sum + part : null;
  }
  // two numbers joined by "czy": the person was not sure either, so both are offered
  function amounts(text) {
    const parts = fold(text).split(/ czy /), unit = /tys/.test(parts[parts.length - 1]) ? 1e3 : /mln|milion/.test(parts[parts.length - 1]) ? 1e6 : 1;
    return parts.map(p => { const n = number(p); return n === null ? null : n < 1000 && unit > 1 ? n * unit : n; }).filter(n => n !== null);
  }
  // -> { iso, from, to }: the date and the place of its words in the text
  function date(text) {
    const f = fold(text); let m;
    const hit = (d, x) => ({ iso: d, from: x.index, to: x.index + x[0].length });
    if ((m = /\b(do |na )?pojutrze\b/.exec(f))) return hit(plus(2), m);
    if ((m = /\b(do |na )?jutro\b/.exec(f))) return hit(plus(1), m);
    if ((m = /\bza tydzien\b/.exec(f))) return hit(plus(7), m);
    if ((m = /\bza (dwa|trzy|cztery|\d) tygodni\w*/.exec(f))) return hit(plus(7 * (ONES[m[1]] || +m[1])), m);
    if ((m = /\b(do )?konca ([a-z]+)/.exec(f))) { const i = MONTHS.findIndex(x => m[2].indexOf(x) === 0); if (i >= 0) return hit(iso(new Date(2026 + (i < 11 ? 1 : 0), i + 1, 0)), m); }
    if ((m = /\b(do |na )?(\d{1,2}) ([a-z]+)/.exec(f))) { const i = MONTHS.findIndex(x => m[3].indexOf(x) === 0); if (i >= 0) return hit(iso(new Date(2026 + (i < 11 ? 1 : 0), i, +m[2])), m); }
    if ((m = /\b(do |we? )(przyszl\w+ )?(niedziel|poniedzial|wtor|srod|czwart|piat|sobot)\w*/.exec(f))) { const d = DAYS.indexOf(m[3]); let n = (d - TODAY.getDay() + 7) % 7 || 7; return hit(plus(n), m); }
    return null;
  }
  const ANCHORS = [
    ['undo', /\bcofnij( to)?\b/], ['save', /\bzapisz( lead)?\b/], ['stop', /\b(koniec dyktowania|stop)\b/], ['find', /\b(znajdz|wyszukaj|pokaz|otworz)\b/], ['new', /\bnowy lead\b/],
    ['company', /\b(firma|dla firmy|z firmy|klient to|lead od|lead dla)\b/], ['topic', /\b(temat|chodzi o|pytaja o|potrzebuja)\b/], ['value', /\b(zmien wartosc na|wartosc|kwota|budzet)\b/], ['due', /\b(termin klienta|termin)\b/],
    ['next', /\bnastepny krok( to)?\b/], ['comment', /\b(komentarz|dopisz|zanotuj)\b/], ['phone', /\b(nowy telefon|telefon|numer)\b/], ['mail', /\b(e-?mail)\b/], ['person', /\b(rozmawiale?a?m z|kontakt|osoba u klienta)\b/]
  ];
  const trim = s => s.replace(/^[\s,:.\-]+|[\s,:.]+$/g, ''), cap = s => s ? s[0].toUpperCase() + s.slice(1) : s;
  // one sentence -> [{ k, text }] in the order it was said; a comment runs to the end of the sentence
  function clauses(sentence) {
    const f = fold(sentence), at = [];
    ANCHORS.forEach(([k, re]) => { const m = re.exec(f); if (m && !at.some(a => m.index >= a.from && m.index < a.to)) at.push({ k, from: m.index, to: m.index + m[0].length }); });
    at.sort((a, b) => a.from - b.from); const c = at.findIndex(a => a.k === 'comment'); if (c >= 0) at.length = c + 1;
    return { head: trim(sentence.slice(0, at.length ? at[0].from : sentence.length)), list: at.map((a, i) => ({ k: a.k, text: trim(sentence.slice(a.to, at[i + 1] ? at[i + 1].from : undefined)) })) };
  }
  // every word of the query starts like some word of the name: "Annę Lis" finds "Anna Lis", "Kopernika" finds "Kopernika"
  function match(q, name) { const stem = w => w.length > 4 ? w.slice(0, Math.max(3, w.length - 2)) : w.slice(0, 3), n = fold(name).split(/[\s.,-]+/), w = fold(q).split(/[\s.,-]+/).filter(x => x.length > 1 && !/^(pan|pania|pani|panem|firma|firme|leady|lead)$/.test(x)); return w.length > 0 && w.every(x => n.some(y => y.indexOf(stem(x)) === 0)); }
  window.HEAR = { number, amounts, date, clauses, match, trim, cap, fold, TODAY: iso(TODAY) };
})();
