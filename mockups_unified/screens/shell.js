// =============================================================================
// File: mockups_unified/screens/shell.js
// Purpose: The frame of the program around a mocked-up screen: the side menu and
//          the bar of a phone, in the classes the dashboard itself uses.
// Example: import { shell } from './shell.js';
//          const main = await shell('apps-home');  main.innerHTML = '...';
// =============================================================================
export const APPS = [
  ['Na co dzień', [
    ['my-work', 'Moja praca', 'Zadania dla Ciebie', 'inbox', 'work', 3],
    ['chat', 'Czat', 'Rozmowa z lokalnym modelem', 'chat', 'ai'],
    ['notes', 'Notatki', 'Wspólne notatki i dyktowanie', 'file-text', 'work'],
    ['projekty', 'Projekty', 'Zadania, wiedza i zespół', 'briefcase', 'work'],
    ['translate', 'Tłumacz', 'Teksty i dokumenty', 'globe', 'ai'],
    ['meeting', 'Bot spotkań', 'Nagranie i streszczenie', 'meeting', 'ai'],
    ['przyjecia', 'Opis zdjęcia skóry', 'Aplikacja zespołu dermatologii', 'image', 'ai'],
  ]],
  ['Dane', [
    ['s3', 'Magazyn danych', 'Pliki i obrazy, zgodne z S3', 'database', 'data'],
    ['tables', 'Tabele i zapytania', 'Dane w tabelach i SQL', 'table', 'data'],
    ['tentabus', 'TentaBus', 'Zdarzenia na bieżąco', 'bus', 'flows'],
    ['tentanas', 'TentaNas', 'Dyski, pule i udostępnianie', 'cylinder', 'data'],
  ]],
  ['Modele i badania', [
    ['ml-studio', 'ML Studio', 'Opisywanie i uczenie modeli', 'flask', 'ai'],
    ['benchmark', 'Benchmark Studio', 'Szybkość i jakość modeli', 'gauge', 'ai'],
    ['code', 'Code Studio', 'Kod razem z agentami', 'code', 'work'],
    ['quant', 'TentaQuant', 'Laboratorium kwantowe', 'atom', 'ai'],
  ]],
];

const MENU = [
  ['Moje aplikacje', [['apps-home', 'Wszystkie aplikacje', 'apps'], ['my-work', 'Moja praca', 'inbox', 3], ['chat', 'Chat', 'chat'], ['notes', 'Notatki', 'file-text'], ['projekty', 'Projekty', 'briefcase'], ['s3', 'Magazyn danych', 'database'], ['tables', 'Tabele i zapytania', 'table']]],
  ['Rdzeń', [['mesh', 'Mesh', 'network', 3], ['clusters', 'Clusters', 'cluster']]],
  ['Przepływy', [['flows', 'Flow Builder', 'workflow'], ['prompts', 'Prompty', 'prompt'], ['scheduler', 'Scheduler', 'clock'], ['rules', 'Reguły', 'rules'], ['documents', 'Dokumenty', 'file-text']]],
  ['Agenci AI', [['agents', 'Agenci', 'brain'], ['skills', 'Skills', 'sparkle'], ['robots', 'Roboty', 'cpu'], ['maps', 'Mapy', 'pin']]],
  ['Zarządzanie', [['services', 'Serwisy', 'services'], ['models', 'Modele', 'model'], ['settings', 'Ustawienia', 'settings'], ['addons', 'Addons', 'puzzle'], ['users', 'Użytkownicy', 'users']], 15],
];

const sprite = (name) => `<svg class="icon" aria-hidden="true"><use href="#i-${name}"/></svg>`;

export async function shell(active) {
  const page = await fetch('/index.html').then((r) => r.text());
  document.body.insertAdjacentHTML('afterbegin', page.match(/<svg[^>]*data-role="sprite"[\s\S]*?<\/svg>/)[0]);
  const { I18n } = await import('/js/i18n.js');
  await I18n.init();
  await I18n.setLanguage?.('pl');
  await import('/js/components/index.js');
  const app = document.createElement('div');
  app.className = 'app';
  app.innerHTML = `
    <header class="mobile-header"><tf-button variant="ghost" icon="list" id="mb" aria-label="Menu"></tf-button>
      <div class="mobile-header-logo"><img src="/tentaflow.png" alt="" width="22"><span>TentaFlow</span></div>
      <tf-avatar initials="AK" size="sm"></tf-avatar></header>
    <div class="sidebar-backdrop" id="sidebar-backdrop"></div>
    <aside class="sidebar" id="app-sidebar">
      <div class="logo"><img class="octo" src="/tentaflow.png" alt=""><span class="name">TentaFlow</span><tf-chip class="sh-env" status="err" label="Produkcja"></tf-chip><tf-button class="sidebar-toggle" variant="ghost" size="sm" icon="chevron-left" aria-label="Zwiń menu"></tf-button></div>
      <div class="sidebar-nav">${MENU.map(([name, items, more]) => `<div class="nav-section${more ? ' is-closed' : ''}"><button class="heading" type="button">${name}${more ? `<small>${more}</small>` : ''}${sprite('chevron-down')}</button>${items.map(([id, label, icon, count]) => `<div class="nav-item${id === active ? ' active' : ''}" data-view="${id}">${sprite(icon)}<span>${label}</span>${count ? `<span class="nav-count">${count}</span>` : ''}</div>`).join('')}</div>`).join('')}</div>
      <div class="footer"><tf-avatar initials="AK" size="sm"></tf-avatar><span class="sh-who"><b>Anna Kowalska</b><span>Administrator</span></span><tf-button variant="ghost" size="sm" icon="more" id="me" aria-label="Konto"></tf-button>
        <tf-menu id="memenu" placement="top-end"><tf-menu-item icon="user" label="Mój profil"></tf-menu-item><tf-menu-item icon="settings" label="Moje ustawienia"></tf-menu-item><tf-menu-item icon="globe" label="Język" shortcut="Polski" submenu></tf-menu-item><tf-menu-divider></tf-menu-divider><tf-menu-item icon="logout" label="Wyloguj"></tf-menu-item></tf-menu></div>
    </aside>
    <main class="main" id="main"></main>`;
  document.body.append(app);
  const menu = app.querySelector('#memenu');
  menu.anchor = app.querySelector('#me');
  menu.anchor.addEventListener('click', () => menu.toggle());
  app.addEventListener('click', (e) => e.target.closest('.nav-section .heading')?.parentElement.classList.toggle('is-closed'));
  const drawer = (open) => document.body.classList.toggle('drawer-open', open);
  app.querySelector('#mb').addEventListener('click', () => drawer(true));
  app.querySelector('.sidebar-backdrop').addEventListener('click', () => drawer(false));
  return app.querySelector('#main');
}
