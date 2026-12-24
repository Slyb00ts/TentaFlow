// =============================================================================
// File: mockups_unified/lib/catalog.js
// Purpose: The control catalogue: mounts every part of parts/*.js, each a list of
//          boxes built only from the real tf-* components of the dashboard.
// =============================================================================
const sprite = await fetch('/index.html').then((r) => r.text());
document.body.insertAdjacentHTML('afterbegin', sprite.match(/<svg[^>]*data-role="sprite"[\s\S]*?<\/svg>/)[0]);

const { I18n } = await import('/js/i18n.js');
await I18n.init();
await I18n.setLocale?.('pl');
await import('/js/components/index.js');

const PARTS = ['base', 'buttons', 'fields', 'choice', 'files', 'windows', 'wizards', 'menus', 'navigation', 'tables', 'cards', 'rights', 'states', 'dates', 'charts', 'chat', 'notes', 'documents', 'boards', 'quantum'];
const links = document.getElementById('links');
const sections = document.getElementById('sections');
const embedded = new URLSearchParams(location.search).has('embedded');
document.body.classList.toggle('is-embedded', embedded);

for (const name of PARTS) {
  let part;
  try { part = (await import(`../parts/${name}.js`)).default; } catch (error) { console.error(`part ${name}: ${error.message}`); continue; }
  const section = document.createElement('section');
  section.id = part.id;
  section.innerHTML = `<h2>${part.title}</h2><div class="mu-grid">${part.boxes.map((b) => `<div class="mu-box w${b.width || 6}${b.bare ? " mu-bare" : ""}" data-box="${b.tags || ''}"><div class="mu-cap">${b.title}<code>${b.tags || ''}</code></div>${b.html || ''}</div>`).join('')}</div>`;
  sections.append(section);
  links.insertAdjacentHTML('beforeend', `<a href="#${part.id}">${part.title}<small>${part.boxes.length}</small></a>`);
  const boxes = section.querySelectorAll('.mu-box');
  for (const [i, box] of part.boxes.entries()) {
    try { await box.mount?.(boxes[i]); } catch (error) { console.error(`${part.id} / ${box.title}: ${error.message}`); }
  }
}

const phone = document.getElementById('phone');
document.getElementById('device').addEventListener('change', (e) => {
  phone.hidden = e.detail.value !== 'phone';
  if (!phone.hidden && !phone.src) phone.src = `${location.pathname}?embedded`;
});
document.getElementById('code').addEventListener('change', (e) => document.body.classList.toggle('show-code', e.detail?.checked ?? e.target.checked));
document.documentElement.dataset.ready = '1';
