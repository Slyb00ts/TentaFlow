const APP = {
  columns: [
    { id: 'see', label: 'Widzi' }, { id: 'add', label: 'Dodaje' }, { id: 'edit', label: 'Zmienia' },
    { id: 'share', label: 'Udostępnia' }, { id: 'remove', label: 'Usuwa' }, { id: 'manage', label: 'Zarządza' },
  ],
  rows: [
    { id: 'g:all', label: 'Wszyscy', sub: 'domyślnie dla każdego', icon: 'globe', group: 'Grupy', noInherit: true },
    { id: 'g:lek', label: 'Lekarze', sub: '64 osoby', icon: 'users', group: 'Grupy' },
    { id: 'g:rad', label: 'Radiologia', sub: '12 osób', icon: 'users', group: 'Grupy' },
    { id: 'u:nowak', label: 'Marek Nowak', sub: 'Lekarze, Radiologia', icon: 'user', group: 'Osoby' },
    { id: 'u:admin', label: 'Administrator', icon: 'user', locked: 'zawsze ma wszystko', group: 'Osoby' },
  ],
  values: {
    'g:all': { see: 'allow', add: 'deny', edit: 'deny', share: 'deny', remove: 'deny', manage: 'deny' },
    'g:lek': { add: 'allow', edit: 'allow' },
    'g:rad': { share: 'allow', remove: 'deny' },
    'u:nowak': { manage: 'allow' },
    'u:admin': { see: 'allow', add: 'allow', edit: 'allow', share: 'allow', remove: 'allow', manage: 'allow' },
  },
};
const from = (value, name) => ({ value, from: name });
APP.inherited = {
  'g:lek': { see: from('allow', 'Wszyscy'), share: from('deny', 'Wszyscy'), remove: from('deny', 'Wszyscy'), manage: from('deny', 'Wszyscy') },
  'g:rad': { see: from('allow', 'Wszyscy'), add: from('deny', 'Wszyscy'), edit: from('deny', 'Wszyscy'), manage: from('deny', 'Wszyscy') },
  'u:nowak': { see: from('allow', 'Wszyscy'), add: from('allow', 'Lekarze'), edit: from('allow', 'Lekarze'), share: from('allow', 'Radiologia'), remove: from('deny', 'Radiologia') },
};

const DATA = {
  columns: [{ id: 'onk', label: 'onkologia' }, { id: 'lab', label: 'laboratorium' }, { id: 'adm', label: 'administracja' }, { id: 'rob', label: 'robocze' }],
  rows: [
    { id: 'g:dane', label: 'Zespół danych', sub: '6 osób', icon: 'users' },
    { id: 'g:lek', label: 'Lekarze', sub: '64 osoby', icon: 'users' },
    { id: 'u:nowak', label: 'Marek Nowak', sub: 'Lekarze', icon: 'user' },
    { id: 'k:pacs', label: 'Klucz: import z PACS', sub: 'program', icon: 'key' },
  ],
  values: {
    'g:dane': { onk: 'delete', lab: 'write', adm: 'read', rob: 'delete' },
    'g:lek': { onk: 'read', lab: 'read', adm: 'none' },
    'u:nowak': { onk: 'write' },
    'k:pacs': { onk: 'write', lab: 'none', adm: 'none', rob: 'none' },
  },
  inherited: {
    'g:lek': { rob: from('none', 'ustawienia magazynu') },
    'u:nowak': { lab: from('read', 'Lekarze'), adm: from('none', 'Lekarze'), rob: from('none', 'Lekarze') },
  },
};

const fill = (id, data) => (box) => { const m = box.querySelector(id); Object.assign(m, structuredClone(data)); m.addEventListener('change', (e) => e.detail.until(new Promise((done) => { setTimeout(done, 500); }))); };

export default {
  id: 'uprawnienia', title: 'Uprawnienia',
  boxes: [
    { title: 'Ma, nie ma, dziedziczy', width: 12, tags: 'tf-rights-matrix kind="choice"', html: `<tf-rights-matrix id="rm1" row-label="Kto"></tf-rights-matrix>`, mount: fill('#rm1', APP) },
    { title: 'Odczyt, zapis, usuwanie', width: 12, tags: 'tf-rights-matrix kind="level"', html: `<tf-rights-matrix id="rm2" kind="level" row-label="Kto"></tf-rights-matrix>`, mount: fill('#rm2', DATA) },
  ],
};
