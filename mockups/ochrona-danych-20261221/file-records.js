// ============ File: file-records.js - Keep per-file decisions and the immutable evidence of each use separate. ============
(() => {
  const OD = window.OD;
  OD.MODELS.fileModel = {
    id: 'klasyfikator-tekstu-pl-demo', name: 'Klasyfikator PL · demo', ver: '1.0',
    rev: OD.fileModel.sha.slice(0, 12), sha: OD.fileModel.sha, src: 'Przeglądarka, model demonstracyjny i reguły',
  };

  const example = (name, value, labels = [], stage = 'done', version = 1) =>
    ({ name, version, result: { value, labels, stage, method: 'przykład z importu' } });
  // Historical records are fixtures. The live text classifier runs only when a new version is supplied.
  const source = {
    'ZAS-0012': [
      example('Umowa Nordwind.pdf', 'tak', ['osoba kontaktowa', 'adres e-mail'], 'done', 3),
      example('Instrukcja pompy.txt', 'nie', [], 'done', 2),
      example('Aneks nr 3.pdf', 'tak', ['imię i nazwisko']),
      example('Części zamienne.csv', 'nie'),
      example('Notatka z serwisu.txt', 'brak', [], 'review'),
      example('Protokół odbioru.pdf', 'brak', [], 'unread'),
    ],
    'ZAS-0018': [
      example('Cennik grudniowy.xlsx', 'nie'),
      example('Regulamin gwarancji.pdf', 'nie', [], 'done', 4),
      example('Tabela stawek.csv', 'nie', [], 'done', 2),
    ],
    'ZAS-0021': Array.from({ length: 11 }, (_, i) =>
      example(`Wypłaty 2026-${String(i + 1).padStart(2, '0')}.xlsx`, 'tak', ['dane pracownika', 'wynagrodzenie'])),
    'ZAS-0022': [
      example('Plan zastępstw.xlsx', 'tak', ['imię i nazwisko']),
      example('Saldo urlopów.xlsx', 'tak', ['dane pracownika']),
      example('Wniosek urlopowy.pdf', 'tak', ['dane pracownika']),
      example('Zasady urlopów.pdf', 'nie'),
    ],
    'ZAS-0033': Array.from({ length: 14 }, (_, i) =>
      example(`Faktura-${String(i + 1).padStart(2, '0')}.pdf`, i === 12 ? 'brak' : 'nie', [], i === 12 ? 'review' : 'done')),
  };
  const idFor = (id, number) => `PL-${id.slice(4)}-${String(number).padStart(2, '0')}`;
  const baseVersions = Object.fromEntries(Object.keys(source).map((id) => [id, structuredClone(OD.ASSETS[id].versions)]));
  OD.importId = 'ZAS-0042';
  OD.projectSource = {
    id: OD.importId, name: 'Materiały z przeglądu', kind: 'Kolekcja dokumentów', place: 'Projekty, Umowy',
    icon: 'folder', owner: 'lis', about: 'Dokumenty dodawane w projekcie Umowy. Każdy plik ma własną ocenę.', personal: 'brak',
  };
  OD.sourceAllowed = () => !OD.exercise && OD.me().who === OD.projectSource.owner;
  let folders;
  OD.resetFiles = () => {
    delete OD.ASSETS[OD.importId];
    folders = {};
    for (const [id, items] of Object.entries(source)) {
      const sets = structuredClone(baseVersions[id]);
      OD.ASSETS[id].versions = sets;
      const original = items.map((item, i) => ({
        ...structuredClone(item), id: idFor(id, i + 1), asset: id,
        at: new Date(sets[0].date + 'T09:00:00').getTime(), log: [],
      }));
      const snapshots = new Map([[sets[0].v, original]]);
      // The collection's past membership is explicit. Older versions do not accrue new files.
      for (const [i, set] of sets.slice(1).entries()) {
        let earlier = original.slice(0, original.length - i - 1);
        if (id === 'ZAS-0012') {
          earlier = original.filter((_, n) => n !== 2);
          if (i === 1) earlier = [...earlier, ...earlier.slice(0, 2).map((f, j) =>
            ({ ...f, id: idFor(id, 90 + j), name: `Kopia · ${f.name}` }))];
        }
        if (id === 'ZAS-0018') earlier = original.slice(1);
        if (id === 'ZAS-0033') earlier = original.slice(0, 12);
        snapshots.set(set.v, earlier.map((file) => ({ ...file, at: new Date(set.date + 'T09:00:00').getTime() })));
      }
      folders[id] = { snapshots, next: original.length + 1 };
    }
  };
  OD.filesAt = (id, rev = OD.ASSETS[id]?.versions[0]?.v) => folders[id]?.snapshots.get(String(rev));
  OD.fileValue = (file) => file.review?.value || file.result.value;
  OD.personalOf = (values) => values.includes('tak') ? 'tak' : values.length && values.every((v) => v === 'nie') ? 'nie' : 'brak';
  OD.fileStats = (files) => {
    const yes = files.filter((f) => OD.fileValue(f) === 'tak').length;
    const fix = files.filter(OD.reviewNeeded).length;
    return { yes, fix, no: files.length - yes - fix };
  };
  OD.reviewNeeded = (file) => OD.fileValue(file) === 'brak';
  OD.folderAccess = (id) => Boolean(OD.filesAt(id)) && OD.assetVisible(id);
  OD.canAddFile = (id) => id === OD.importId ? OD.sourceAllowed()
    : !OD.exercise && OD.folderAccess(id) && OD.me().who === OD.ASSETS[id].owner && !OD.ASSETS[id].deleted;
  OD.canReviewFile = (id) => !OD.exercise && OD.folderAccess(id) && Boolean(OD.me().correct);
  OD.fileRoute = (asset, file, version) => {
    const q = new URLSearchParams({ widok: 'pliki' });
    if (file) q.set('plik', file);
    if (version) q.set('v', version);
    return `#/katalog/${asset}?${q}`;
  };
  const frozen = (file) => ({
    id: file.id, version: file.version, personal: OD.fileValue(file),
    source: file.review ? 'korekta' : file.result.method, decision: file.log.length,
    ...(file.task ? { task: file.task } : {}),
  });
  const capture = (asset, version, files) => {
    const refs = files.map(frozen);
    return { asset, v: String(version), files: refs, personal: OD.personalOf(refs.map((f) => f.personal)) };
  };
  OD.captureInput = (asset, numbers, v = OD.ASSETS[asset].versions[0].v) => {
    const group = OD.filesAt(asset, v);
    if (!folders[asset]) return { asset, v, personal: OD.world().metadata[asset].value };
    if (!group || !numbers?.length) throw new Error('Missing input document list');
    const files = numbers.map((n) => group.find((f) => f.id === (typeof n === 'number' ? idFor(asset, n) : n)));
    if (files.some((f) => !f)) throw new Error('Missing input file revision');
    return capture(asset, v, files);
  };
  OD.linkInputs = (input) => {
    if (input.members) {
      Object.assign(input, OD.captureInput(input.asset, input.members, input.v));
      delete input.members;
    }
  };
  OD.inputDocument = (input, ref) => OD.folderAccess(input.asset) &&
    OD.filesAt(input.asset, input.v)?.find((f) => f.id === ref.id && f.version === ref.version);
  OD.filesSummary = (i) => {
    if (!i.files?.length) return '';
    return i.files.map((ref) => {
      const file = OD.inputDocument(i, ref);
      const text = file ? `<a class="lnk" href="${OD.fileRoute(i.asset, ref.id, i.v)}">${OD.esc(file.name)}</a> · ${OD.esc(ref.id)}` : OD.esc(ref.id);
      return `<small class="evidence-file">${text} · w. ${ref.version} · ${OD.PERSONAL[ref.personal].toLowerCase()}</small>`;
    }).join('');
  };
  OD.fileDecisionText = (file) => {
    if (file.review) return `Korekta · ${OD.who(file.review.by).name}`;
    if (file.result.stage === 'unread') return 'Nie udało się odczytać treści';
    if (file.result.method === 'błąd analizy') return 'Analiza nie powiodła się';
    if (file.result.stage === 'review') return file.result.reason || 'Za mało informacji do decyzji';
    if (file.result.value === 'nie') return 'Brak rozpoznanych danych osobowych';
    return OD.cap(file.result.labels.join(', '));
  };
  OD.nextTaskNumber = () => Math.max(...OD.RUNS.map((r) => Number(r.id.split('-')[1]) || 0)) + 1;

  // Analyse the submitted version only. The source text is never copied into the catalog or journal.
  const analyse = (item, text, ver, batch) => {
    if (!text.trim() || /[\u0000\ufffd]/u.test(text)) return;
    const { asset } = item;
    const stamp = OD.now();
    const by = OD.me().who;
    const run = {
      id: `ZAD-${OD.nextTaskNumber()}`, who: by, start: stamp, type: 'Klasyfikacja pliku', origin: 'dashboard',
      where: 'Automatycznie po zapisie', node: 'przeglądarka lokalna', batch, sourceVersion: ver,
      dur: null, status: 'live', sourceAsset: asset, fresh: true, classifier: true, calls: [],
    };
    OD.putRun(run);
    item.task = run.id;
    const t = OD.now() - stamp;
    const attempt = { model: 'fileModel', t, d: null, status: 'live', inputs: [capture(asset, ver, [item])] };
    const call = { kind: 'model', name: 'Rozpoznanie danych osobowych', t, d: null, status: 'live',
      sub: `Wersja ${item.version} · ${item.id}`, attempts: [attempt] };
    run.calls.push(call);
    OD.putRun(run);
    const begin = performance.now();
    try {
      item.result = OD.classifyText(text);
      call.out = OD.fileDecisionText(item);
      run.status = 'ok';
    } catch {
      item.result = { value: 'brak', stage: 'review', labels: [], method: 'błąd analizy' };
      run.status = 'err';
      attempt.error = 'Nie ukończono analizy. Przekazano plik do sprawdzenia.';
    }
    attempt.inputs = [capture(asset, ver, [item])];
    attempt.d = call.d = Math.max(1, Math.ceil(performance.now() - begin));
    run.dur = t + attempt.d;
    attempt.status = call.status = run.status;
    OD.putRun(run);
  };
  OD.importTexts = (asset, submissions, previous = null) => {
    if (!OD.canAddFile(asset) || !OD.recording || !submissions.length) return [];
    const files = OD.filesAt(asset) || [];
    if (previous && (!files.includes(previous) || submissions.length !== 1)) return [];
    if (asset === OD.importId && !OD.ASSETS[asset]) {
      OD.ASSETS[asset] = { ...OD.projectSource, versions: [] };
      folders[asset] = { snapshots: new Map(), next: 1 };
      for (const world of Object.values(OD.worlds)) {
        world.metadata[asset] = { value: 'brak', log: [] };
      }
    }
    const by = OD.me().who;
    const stamp = OD.now();
    const added = submissions.map(({ name, example }) => ({
      id: previous ? previous.id : idFor(asset, folders[asset].next++),
      asset, name, example, version: previous ? previous.version + 1 : 1, at: stamp, log: [],
      result: { value: 'brak', stage: 'unread', labels: [], method: 'brak odczytu' },
    }));
    const versions = OD.ASSETS[asset].versions;
    const ver = String(versions.length ? Number(versions[0].v) + 1 : 1);
    const next = [...added, ...files.filter((f) => f !== previous)];
    folders[asset].snapshots.set(ver, next);
    const size = OD.count(next.length, 'plik', 'pliki', 'plików');
    const what = previous ? `Zmieniono plik ${previous.id} · wersja ${added[0].version}`
      : `Dodano ${OD.count(added.length, 'plik', 'pliki', 'plików')}${versions.length ? '' : ' · utworzono zbiór'}`;
    versions.unshift({ v: ver, date: OD.isoDay(stamp), by, size, what });
    const batch = added.length > 1 ? `IMP-${asset.slice(4)}-${ver}` : null;
    added.forEach((item, index) => analyse(item, submissions[index].text, ver, batch));
    return added;
  };
})();
