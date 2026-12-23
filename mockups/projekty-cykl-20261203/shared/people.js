// ===== File: people.js - the window "Nowa osoba" of Kontakty (PJ.newPerson): one for every screen that needs a person of a client =====
// o: {company, roles: [names of a role in a deal], done(person, role)}. The person joins Kontakty at once; the screen shows the toast with "Cofnij".
(function () {
  'use strict';
  const PJ = window.PJ, D = PJ.D, esc = PJ.esc, icon = PJ.icon;
  PJ.newPerson = function (o) {
    const co = D.company(o.company), id = 'np-' + Math.random().toString(36).slice(2, 7), row = (k, t, ph, x) => `<label for="${id}-${k}">${t}</label><input class="input" id="${id}-${k}" name="${k}" placeholder="${ph}"${x || ''}>`;
    const w = PJ.window({ title: 'Nowa osoba: ' + co.short, icon: 'user-plus', size: 'sm', body: `<div class="pj-form">${row('name', 'Imię i nazwisko', 'np. Joanna Nowicka', ' autofocus')}${row('title', 'Stanowisko', 'np. Administrator systemów')}${row('email', 'E-mail', 'imie.nazwisko@firma.pl', ' type="email"')}${row('phone', 'Telefon', '+48 …')}${o.roles ? `<label for="${id}-role">Rola w szansie</label><select class="select" id="${id}-role">${o.roles.map(r => `<option>${esc(r)}</option>`).join('')}</select>` : ''}</div><p class="pj-form-err" role="alert" hidden></p>`,
      foot: `<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>${icon('check')}Dodaj osobę</button>` });
    const f = k => w.el.querySelector(`#${id}-${k}`), v = k => f(k).value.trim(), err = (k, t) => { const e = w.el.querySelector('.pj-form-err'); e.hidden = false; e.textContent = t; f(k).focus(); };
    w.el.querySelector('[data-ok]').addEventListener('click', () => {
      if (v('name').split(/\s+/).length < 2) { err('name', 'Wpisz imię i nazwisko.'); return; } if (!/^[^@\s]+@[^@\s]+\.[a-z]{2,}$/i.test(v('email'))) { err('email', 'Wpisz poprawny adres e-mail.'); return; }
      const same = D.persons.filter(p => p.email === v('email'))[0]; if (same) { err('email', `Ten adres ma już ${same.name}.`); return; }
      const p = D.addPerson({ name: v('name'), company: co.id, title: v('title') || 'osoba kontaktowa', email: v('email'), phone: v('phone') || null }), role = o.roles ? f('role').value : null; w.close(); o.done(p, role);
    });
    return w;
  };
})();
