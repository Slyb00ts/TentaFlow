const wave = Array.from({ length: 48 }, (_, i) => Math.abs(Math.sin(i * 0.55) * Math.cos(i * 0.21)) * 0.8 + 0.08);
const commands = [{ name: 'newline', label: 'nowa linia' }, { name: 'paragraph', label: 'nowy akapit' }, { name: 'heading', label: 'nagłówek' }, { name: 'list', label: 'lista' }, { name: 'stop', label: 'zakończ dyktowanie' }];
const speak = (id, now) => (box) => { const d = box.querySelector(id); d.commands = commands; const draw = () => d.draw({ level: 0.6, wave, elapsedMs: 42000, canUndo: true, ...now }); draw(); setTimeout(draw, 400); };

export default {
  id: 'notatki', title: 'Notatki i dyktowanie',
  boxes: [
    { title: 'Edytor notatki', width: 12, tags: 'tf-rich-editor', html: `<div id="ed" class="mu-editor"></div>`,
      async mount(box) {
        const { loadEditorVendor } = await import('/js/lib/collab/doc-store.js');
        await import('/js/components/tf-rich-editor.js');
        const vendor = await loadEditorVendor();
        const { Y, awareness } = vendor;
        const doc = new Y.Doc();
        const el = document.createElement('tf-rich-editor');
        el.setAttribute('dictation', '');
        box.querySelector('#ed').append(el);
        el.options = { ...el.options, toolbar: true, placeholder: 'Zacznij pisać' };
        el.vendor = vendor;
        el.entry = { ydoc: doc, presence: { awareness: new awareness.Awareness(doc) }, editable: true, writable: true, status: 'saved', pending: [], flush() {} };
        doc.getText('title').insert(0, 'Odprawa radiologii, 24 grudnia');
        el.mount();
        const { state } = el.view; const s = state.schema.nodes;
        const p = (t) => s.paragraph.create(null, t ? state.schema.text(t) : null);
        const nodes = [p('Drugi aparat wraca do pracy w poniedziałek. Do tego czasu badania przejmuje pracownia nr 1, a pilne przypadki idą przez izbę przyjęć.')];
        const H = s.heading, L = s.bullet_list || s.bulletList, I = s.list_item || s.listItem;
        if (H) nodes.push(H.create({ level: 2 }, state.schema.text('Do zrobienia')));
        if (L && I) nodes.push(L.create(null, ['Marek: przenieść 14 badań z poniedziałku', 'Anna: sprawdzić dawki z ostatniego tygodnia', 'Tomasz: potwierdzić termin serwisu'].map((t) => I.create(null, p(t)))));
        el.view.dispatch(state.tr.replaceWith(0, state.doc.content.size, nodes));
      } },
    { title: 'Dyktowanie do notatki', width: 12, tags: 'tf-dictation', html: '<tf-dictation id="d1"></tf-dictation>', mount: speak('#d1', { state: 'listening' }) },
    { title: 'Dyktowanie w polu', width: 6, tags: 'tf-dictation variant="field"', html: `<div class="mu-col"><tf-textarea label="Opis zgłoszenia" rows="3" value="Aparat w pracowni nr 2 nie zapisuje obrazów od rana."></tf-textarea><tf-dictation variant="field" id="d2"></tf-dictation></div>`, mount: speak('#d2', { state: 'recognizing', elapsedMs: 7000 }) },
    { title: 'Wstrzymane i bez mikrofonu', width: 6, tags: 'tf-dictation', html: `<div class="mu-col"><tf-dictation variant="field" id="d3"></tf-dictation><tf-dictation id="d4"></tf-dictation></div>`, mount(box) { speak('#d3', { state: 'paused', elapsedMs: 63000 })(box); speak('#d4', { state: 'denied' })(box); } },
    { title: 'Lista notatek', width: 4, tags: 'tf-tree, tf-list', html: '<tf-tree id="nt" aria-label="Notatki"></tf-tree>', mount(box) { const tree = box.querySelector('#nt'); tree.expandedIds = ['z', 'm']; tree.selectedId = 'o'; tree.nodes = [{ id: 'z', label: 'Zespół radiologii', icon: 'folder', children: [{ id: 'o', label: 'Odprawa, 24 grudnia', icon: 'file-text' }, { id: 'd', label: 'Dyżury świąteczne', icon: 'file-text' }, { id: 's', label: 'Serwis aparatów', icon: 'file-text' }] }, { id: 'm', label: 'Moje', icon: 'folder', children: [{ id: 'x', label: 'Szkic pisma', icon: 'file-text' }] }]; } },
    { title: 'Kto ma dostęp', width: 8, tags: 'tf-share-dialog', html: '<div class="mu-row"><tf-button variant="secondary" icon="share" id="sh">Udostępnij notatkę</tf-button></div>',
      async mount(box) { await import('/js/components/tf-share-dialog.js'); box.querySelector('#sh').addEventListener('click', () => { const d = document.createElement('tf-share-dialog'); document.body.append(d); d.model = { requestId: 'r2', revision: 1, target: 'note', targetId: 'n1', mode: 'share', title: 'Odprawa radiologii', canProjects: true, canOrg: true, direct: [{ kind: 'user', id: 'u1', name: 'Marek Nowak', role: 'Radiologia', access: 'read' }] }; }); } },
  ],
};
