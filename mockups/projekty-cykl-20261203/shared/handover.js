// ===== File: handover.js - the section "Szansa i oferta" of a project (PJ.salesView): what it got from Sprzedaż, by the level of insight =====
// brak    nothing at all, not even a note that something is hidden
// zakres  the deal, scope, requirements, documents, people and dates, no amounts
// budzet  also the amounts of the accepted offer and of the stages
// pelny   also every version of the offer
// The cost and the margin stay in Sprzedaż on every level.
// The same function draws the preview in S02 and the section in P02, so the preview cannot say something else than the project.
(function () {
  'use strict';
  const PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, zl = n => F.int(+n || 0) + ' zł', day = iso => iso ? F.date(iso) : 'bez daty';
  PJ.INSIGHT = [['brak', 'Brak'], ['zakres', 'Zakres'], ['budzet', 'Budżet'], ['pelny', 'Pełny']];
  PJ.INSIGHT_HINT = { brak: 'nic ze sprzedaży', zakres: 'co obiecano, bez kwot', budzet: 'zakres i kwoty przyjętej oferty', pelny: 'także wcześniejsze wersje oferty' };
  // a quantity with its unit in the right form; a unit typed by hand stays as it is
  const FORMS = [['dzień', 'dni', 'dni'], ['rok', 'lata', 'lat'], ['godzina', 'godziny', 'godzin'], ['licencja', 'licencje', 'licencji'], ['miesiąc', 'miesiące', 'miesięcy'], ['osoba', 'osoby', 'osób'], ['serwerownia', 'serwerownie', 'serwerowni']];
  PJ.qty = (n, unit) => { const f = FORMS.filter(x => x.indexOf(unit) >= 0)[0]; return `${n} ${f ? PJ.plural(+n, f[0], f[1], f[2]) : unit}`; };
  const sec = (ic, t, n, h) => h ? `<section class="ho-sec"><div class="pj-sec-title">${icon(ic)}${t}${n ? `<span class="n">${n}</span>` : ''}</div>${h}</section>` : '', row = (a, b, c) => `<div class="ho-row"><span class="ho-who"><b>${esc(a)}</b>${b ? `<small>${esc(b)}</small>` : ''}</span>${c ? `<span class="ho-v">${c}</span>` : ''}</div>`;
  PJ.salesView = function (r, lv) {
    if (!r || lv === 'brak') return ''; const d = D.deal(r.deal), money = lv === 'budzet' || lv === 'pelny', full = lv === 'pelny', o = r.offer && D.offer(r.offer), amt = p => zl(r.revenue * p / 100);
    return `<div class="ho-view"><div class="ho-top"><span class="ho-who"><b>${esc(d ? d.title : 'Szansa')}</b><small>${esc(r.version ? `Oferta ${r.version}, przyjęta ${day(r.accepted || r.at)}` : 'bez oferty w Sprzedaży')}</small></span>${money ? `<b class="ho-sum">${zl(r.revenue)}</b>` : ''}</div>
      ${full && o ? `${d.offers.filter(id => id !== r.offer).map(id => D.offer(id)).map(x => row('Oferta ' + x.version, x.state, zl(x.revenue))).join('')}` : ''}
      ${r.note ? `<div class="ho-note">${PJ.avatar(r.from, { size: 'sm' })}<span><b>${esc(D.person(r.from).name)}</b><q>${esc(r.note)}</q></span></div>` : ''}
      ${sec('layers', 'Zakres', r.lines.length, r.lines.map(l => row(l.what, PJ.qty(l.qty, l.unit), money ? zl(l.qty * l.price) : '')).join(''))}
      ${sec('cpu', 'Rozwiązanie', 0, r.solution.map(x => row(x[2], x[1])).join('') + (r.days ? row('Pracochłonność', 'suma od ekspertów', PJ.qty(r.days, 'dni')) : ''))}
      ${sec('flag', 'Etapy i faktury', r.stages.length, r.stages.map(s => row(s.name, day(s.date), money ? amt(s.pct) : '')).join(''))}
      ${sec('alert', 'Ustalenia z umowy', r.terms.length, r.terms.map(t => row(t[0], t[1])).join(''))}
      ${sec('check-square', 'Wymagania', r.reqs.length, r.reqs.map(q => row(q[0], q[1] + (q[3] ? ': ' + q[3] : ''))).join(''))}
      ${sec('folder', 'Dokumenty', r.docs.length, r.docs.map(x => row(x.name, `${x.from}, ${day(x.at)}`)).join(''))}
      ${sec('contact', 'Osoby u klienta', r.people.length, r.people.map(id => D.person(String(id).replace('person:', ''))).filter(Boolean).map(p => row(p.name, [p.title, p.phone].filter(Boolean).join(', '))).join(''))}
      ${full && d && PJ.canApp('sprzedaz') ? `<div class="pj-actions"><a class="btn btn-sm" href="p37-szansa.html?szansa=${d.id}&jako=${D.me}">${icon('trending-up')}Karta szansy</a></div>` : ''}</div>`;
  };
  // the section for the person who looks at a project; empty = the section does not exist for them
  PJ.projectSales = pid => PJ.salesView(D.handover(pid), D.insight(pid, D.me));
})();
