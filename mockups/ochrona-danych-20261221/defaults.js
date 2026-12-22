// ============ File: defaults.js - Keep catalog decisions separate from values captured at the start of each job. ============
(() => {
  const OD = window.OD;

  // These are approved uses, independent of the model's decision about a file.
  const scopes = {
    chat: { name: 'Przepływ odpowiedzi w czacie', from: 'z przepływu odpowiedzi w czacie' },
    scan: { name: 'Automatyczna klasyfikacja plików', from: 'z reguły klasyfikacji plików', purpose: 'Rozpoznawanie danych osobowych w dodawanych plikach' },
  };
  OD.sampleReference = (ref, external) => {
    if (!ref) return null;
    return external ? { kind: 'out', id: `RCP/2026/${ref.id.slice(-2)}`, register: OD.EXTERNAL_REGISTER, from: ref.from } : { ...ref };
  };
  OD.sampleRules = (external) => {
    const rules = {};
    const add = (id, scope, from, purpose, ref) => {
      rules[id] = { id, scope, from, purpose: purpose ? { text: purpose, from } : null,
        ref: ref ? OD.sampleReference({ kind: 'in', id: ref, from }, external) : null, log: [] };
    };
    for (const [id, entry] of Object.entries(scopes)) add(id, entry.name, entry.from, entry.purpose, entry.ref);
    rules.scan.ref = { kind: 'out', id: 'RCP/IT/18', register: 'Rejestr organizacji', from: scopes.scan.from };
    for (const a of Object.values(OD.ASSETS)) {
      if (!a.deleted) add(a.id, `Pytania o zbiór · ${a.name}`, `z reguły odpowiedzi o zbiorze ${a.name}`, a.inherit?.purpose, a.inherit?.ref);
    }
    return rules;
  };
  const variants = (world, keys) => {
    const seen = new Map();
    for (const { scope, from, purpose, ref } of keys.map((k) => world.rules[k]).filter(Boolean)) {
      if (!purpose && !ref) continue;
      const active = !ref || ref.kind === 'out' || world.activities.some((a) => a.id === ref.id && a.status === 'aktywna');
      if (!active && !purpose) continue;
      const link = active ? ref : null;
      const key = JSON.stringify([purpose?.text, link?.kind, link?.register, link?.id]);
      if (!seen.has(key)) seen.set(key, { scope, from, purpose: purpose && { text: purpose.text, from }, ref: link && { ...link, from } });
    }
    return [...seen.values()];
  };
  OD.assignOperation = (world, job, keys) => {
    const options = variants(world, keys);
    job.candidates = options.length > 1 ? options : [];
    job.purpose = options.length === 1 ? options[0].purpose : null;
    job.ref = options.length === 1 ? options[0].ref : null;
  };

  OD.inheritForChat = (world, job, id) => OD.assignOperation(world, job, [id, 'chat']);

  OD.allowMetadata = (asset) => !asset.deleted && !OD.filesAt(asset.id) && (OD.me().correct || OD.me().who === asset.owner);
  OD.editMetadata = (asset) => {
    if (!OD.allowMetadata(asset)) return;
    const mark = OD.world().metadata[asset.id];
    OD.window({
      title: 'Oznaczenie zbioru', subtitle: asset.name, width: 530, icon: 'database',
      body: `<tf-segmented label="Czy zbiór zawiera dane osobowe?" value="${mark.value}" size="md">${Object.entries(OD.PERSONAL).map(([v, name]) => `<option value="${v}">${name}</option>`).join('')}</tf-segmented>
        <p class="w-lead">Nowe zadania odczytają zmienione oznaczenie. Wcześniejsze zachowają wartość z chwili użycia danych.</p>
        <tf-textarea label="Powód zmiany" rows="2" placeholder="Co ustalono podczas sprawdzenia zbioru?"></tf-textarea>`,
      foot: OD.windowFoot('Zapisz oznaczenie'),
      action: (act, win) => {
        const value = win.querySelector('tf-segmented').value;
        const field = win.querySelector('tf-textarea');
        const reason = field.value.trim();
        if (value === mark.value || !reason) {
          field.setAttribute('error', value === mark.value ? 'Wybierz inne oznaczenie niż obecne.' : 'Opisz powód zmiany.');
          return;
        }
        mark.log.unshift({ at: OD.now(), by: OD.me().who, title: 'Zmieniono oznaczenie zbioru', reason,
          changes: [{ field: 'Dane osobowe', before: OD.PERSONAL[mark.value], after: OD.PERSONAL[value] }] });
        mark.value = value;
        win.close(true);
        OD.refresh();
        OD.toast('Zmieniono oznaczenie', 'Nowa wartość dotyczy kolejnych zadań.');
      },
    });
  };
  const description = (entry) => {
    const ref = entry.ref;
    const number = !ref ? 'Bez czynności' : ref.kind === 'in' ? ref.id : `${ref.id} · ${ref.register || 'rejestr zewnętrzny'}`;
    return `${OD.esc(entry.purpose?.text || 'Bez celu')} · ${OD.esc(number)}`;
  };
  OD.choicePanel = (job) => {
    if (!job.candidates?.length) return '';
    return `<section class="card block job-sources"><h2>Różne ustawienia dla tego zadania</h2>
      <p class="quiet">${OD.me().fill ? 'Wybierz właściwy cel i czynność albo uzupełnij je ręcznie. Sprawdź wartości przed zapisaniem.' : 'Osoba uprawniona do uzupełnienia zadania musi wybrać właściwe wartości.'}</p>
      ${job.candidates.map((entry, i) => `<div class="rule-line"><div><b>${OD.esc(entry.scope)}</b><p>${description(entry)}</p></div>
        ${OD.me().fill ? `<tf-button variant="secondary" size="sm" data-choice="${i}" aria-label="Wybierz · ${OD.esc(entry.scope)}">Wybierz</tf-button>` : ''}</div>`).join('')}</section>`;
  };
  OD.rulesPanel = (id) => {
    if (!OD.me().correct || OD.ASSETS[id].deleted) return '';
    const sample = OD.promptFor(id);
    const keys = sample ? [id, 'chat'] : OD.filesAt(id) ? [] : [id];
    const rules = (OD.filesAt(id) ? [...keys, 'scan'] : keys).map((key) => OD.world().rules[key]);
    const choice = variants(OD.world(), keys).length > 1;
    return `<section class="card block job-sources">
      <div class="bh"><h2>Ustawienia nowych zadań</h2>
        ${sample ? '<tf-button size="sm" variant="secondary" icon="chat" data-prompt>Wypróbuj w czacie</tf-button>' : ''}</div>
      <p class="quiet">Reguły przypisują cel i czynność do konkretnej operacji. Klasyfikacja plików ma osobną regułę dla całej organizacji. Zapisane zadania zachowują swoje wartości.</p>
      ${choice ? '<tf-alert tone="warning" title="Różne ustawienia" message="Po uruchomieniu zadania trzeba będzie wybrać właściwe wartości na jego karcie."></tf-alert>' : ''}
      ${rules.map((rule) => {
        const invalid = rule.ref?.kind === 'in' && OD.entry('act', rule.ref.id)?.status !== 'aktywna';
        return `<div class="rule-line"><div><b>${OD.esc(rule.scope)}</b><p>${rule.purpose || rule.ref ? description(rule) : 'Brak ustawień'}</p>
          ${invalid ? '<p class="warn">Czynność nie jest aktywna. Nowe zadania nie przejmą jej numeru.</p>' : ''}
          ${rule.log.length ? `<tf-disclosure label="Historia ustawienia">${OD.history(rule.log)}</tf-disclosure>` : ''}</div>
          <tf-button size="sm" icon="edit" variant="ghost" data-rule="${rule.id}" aria-label="Zmień ustawienie · ${OD.esc(rule.scope)}">${rule.purpose || rule.ref ? 'Zmień' : 'Ustaw'}</tf-button></div>`;
      }).join('')}
    </section>`;
  };
})();
