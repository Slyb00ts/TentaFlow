// =============================================================================
// File: chat.js - The sample conversation: a question is recorded as an AI job
// before any model starts, and every message leads to its place in Zdarzenia.
// =============================================================================
(() => {
  const OD = window.OD;
  const { esc, ic, clock } = OD;
  const Q = {
    koniec: { members: [1, 3], ask: 'Kiedy kończy się umowa z Nordwind?', asset: 'ZAS-0012', kept: 6, reply: 'Umowa z Nordwind Logistyka obowiązuje do 30 czerwca 2028. Wypowiedzenie trzeba złożyć 3 miesiące wcześniej.' },
    kontakt: { ask: 'Kto jest osobą kontaktową w Baltic Port?', asset: 'ZAS-0041', kept: 1, reply: 'W karcie klienta jest wpisany kierownik utrzymania ruchu. Telefon i e-mail znajdziesz w Kontaktach.' },
    place: { members: [11], ask: 'Czy zamknięto już listę płac za listopad?', asset: 'ZAS-0021', kept: 1, reply: 'Listę płac zamknięto. Ostatnie zestawienie pochodzi z 10 grudnia.' },
    urlop: { members: [1, 2], ask: 'Ile dni urlopu zostało działowi serwisu?', asset: 'ZAS-0022', kept: 9, reply: 'Działowi serwisu zostało razem 47 dni, z czego 11 to dni zaległe.' },
    powroty: { ask: 'Które zgłoszenia wracają najczęściej?', asset: 'ZAS-0024', kept: 8, reply: 'Najczęściej wracają zgłoszenia o wyciekach z agregatów: 34 z 212 w listopadzie.' },
    gwarancja: { members: [2], ask: 'Jaka jest gwarancja na części?', asset: 'ZAS-0018', kept: 5, reply: 'Gwarancja na części wynosi 24 miesiące od dnia montażu.' },
    mail: { ask: 'Napisz krótkie podziękowanie za spotkanie.', reply: 'Dziękuję za dzisiejsze spotkanie i konkretne ustalenia. Podsumowanie prześlę do jutra.' },
  };
  const available = (q) => !q.asset || OD.assetVisible(q.asset);
  const FOR = { lis: ['koniec', 'kontakt'], ziel: ['urlop', 'gwarancja'], nowak: ['powroty', 'gwarancja'] };
  const OTHER = 'Nie mam pewnej odpowiedzi. Napisz, której umowy albo którego klienta dotyczy pytanie.';
  const MODELS = [['bielik26', 'mac-studio-1'], ['gemma', 'serwer-gpu-1']];
  let chat;
  OD.resetChat = () => { chat = { conv: {}, draft: '', model: 'bielik26', failed: 0 }; };
  OD.resetChat();
  const mine = () => OD.CONVERSATIONS.filter((c) => c.who === OD.me().who && c.runs.length).sort((a, b) => b.last - a.last);
  const current = () => { const who = OD.me().who; const id = chat.conv[who]; return id === 'new' ? null : OD.convs[id] || mine()[0] || null; };
  const here = () => OD.route.parts[0] === 'czat';
  const makeFilePrompt = (id, file) => {
    if (!file || !OD.isFileReader(id) || !OD.filesAt(id).includes(file) || file.result.stage === 'unread' || OD.reviewNeeded(file)) return;
    const input = OD.captureInput(id, [file.id]);
    const example = file.example === 'pump' || (file.id === 'PL-0012-02' && !file.task);
    const ask = example ? 'Co ile miesięcy wymieniać filtr pompy według instrukcji?' : `Jakie oznaczenie ma plik ${file.id} w wersji ${file.version}?`;
    const reply = example ? 'Instrukcja zaleca wymianę filtra co trzy miesiące.' :
      `Dane osobowe · ${OD.PERSONAL[input.personal]}. ${OD.fileDecisionText(file)}.`;
    return { ask, reply, asset: id, input, kept: 1, title: file.name };
  };
  OD.openFilePrompt = (id, file) => {
    const pin = makeFilePrompt(id, file);
    if (!pin) return;
    chat.pinned = pin;
    chat.draft = pin.ask; chat.failed = 0;
    chat.conv[OD.me().who] = 'new';
    OD.go('#/czat', { from: OD.placeName() });
  };
  OD.promptFor = (id) => Object.values(Q).find((q) => q.asset === id)?.ask;
  OD.openPrompt = (id) => {
    const question = OD.promptFor(id);
    if (!question || !OD.assetVisible(id)) return;
    chat.pinned = null; chat.draft = question; chat.failed = 0;
    OD.go('#/czat', { from: OD.placeName() });
    document.querySelector('.c-box textarea')?.focus();
  };

  // ----- Asking: record the job, then the data and the attempt, and only then run -------
  const start = (text) => {
    const me = OD.me().who;
    let conv = current();
    const pin = chat.pinned;
    chat.pinned = null;
    const q = pin && available(pin) ? { ...pin, reply: pin.ask === text ? pin.reply : 'To demonstracja wyboru źródła. Na karcie zadania sprawdzisz wskazany plik i wersję.' }
      : Object.values(Q).find((x) => available(x) && x.ask.toLowerCase() === text.toLowerCase()) || { reply: OTHER };
    if (!conv) {
      const no = OD.CONVERSATIONS.filter((c) => c.fresh).length + 1;
      conv = { id: `ROZ-80${String(no).padStart(2, '0')}`, origin: 'chat', who: me, title: text.length > 44 ? `${text.slice(0, 42).trim()}…` : text, where: 'Czat', fresh: true };
      OD.CONVERSATIONS.push(conv); chat.conv[me] = conv.id;
    }
    const no = OD.nextTaskNumber(); const model = chat.model; const node = MODELS.find(([m]) => m === model)[1];
    const t0 = OD.now(); const since = () => Math.round(OD.now() - t0);
    const run = { id: `ZAD-${no}`, conv: conv.id, who: me, start: t0, dur: null, status: 'live', type: 'Odpowiedź na pytanie', where: conv.where, node: 'mac-studio-1', ask: text, sourceAsset: q.input ? null : q.asset, reply: '', calls: [], fresh: true, stage: 1 };
    const write = () => { if (!OD.RUNS.includes(run)) return false; OD.putRun(run); if (['czat', 'zdarzenia'].includes(OD.route.parts[0]) || (OD.route.parts[0] === 'ochrona' && ['zadania', 'braki'].includes(OD.route.parts[1]))) OD.refresh(); return true; };
    OD.RUNS.push(run); write();
    const inputs = q.input ? [q.input] : q.asset ? [OD.captureInput(q.asset, q.members)] : []; const answer = { kind: 'model', name: 'Odpowiedź', sub: q.asset ? `Układa odpowiedź z ${q.kept} ${OD.plural(q.kept, 'fragmentu', 'fragmentów', 'fragmentów')}` : 'Odpowiada bez sięgania do zbiorów', in: text };
    setTimeout(() => {
      if (q.asset) run.calls.push({ kind: 'search', name: 'Wyszukiwanie w dokumentach', t: 60, d: since() - 60, sub: OD.count(q.kept, 'fragment przekazano', 'fragmenty przekazano', 'fragmentów przekazano') + ' do odpowiedzi', reads: inputs, kids: [{ kind: 'model', name: 'Wektor zapytania', t: 80, d: 140, sub: 'Zamienia zapytanie na liczby, po których szuka baza', attempts: [{ t: 80, d: 140, model: 'embed', inputs: [] }] }, { kind: 'data', name: 'Przeszukanie kolekcji', t: 240, d: since() - 300, sub: 'Znaleziono pasujące fragmenty', reads: inputs }] });
      run.stage = 2; write();
    }, 1100);
    setTimeout(() => { answer.t = since(); Object.assign(answer, { d: null, status: 'live', attempts: [{ t: answer.t, d: null, status: 'live', model, node, inputs }] }); run.calls.push(answer); run.stage = 3; write(); }, 2100);
    setTimeout(() => {
      const d = since() - answer.t; Object.assign(answer, { d, status: 'ok', out: q.reply }); Object.assign(answer.attempts[0], { d, status: 'ok', ttft: Math.round(d * 0.3) });
      Object.assign(run, { status: 'ok', dur: since(), reply: q.reply, stage: 4 });
      if (write() && !here() && OD.job(run.id) && OD.isMine(run) && !document.querySelector('tf-window')) OD.toast('Zadanie zakończone', run.id, 'success');
    }, 4600);
    return run;
  };
  // The question leaves the field only after its record exists.
  OD.askQuestion = (text = chat.draft) => {
    chat.draft = text.trim();
    if (!chat.draft) return null;
    if (!OD.recording) { chat.failed = OD.now(); OD.refresh(); return null; }
    if (chat.pinned) {
      const { asset, input } = chat.pinned;
      const [ref] = input.files;
      const current = OD.filesAt(asset)?.find((f) => f.id === ref.id && f.version === ref.version);
      const refreshed = makeFilePrompt(asset, current);
      if (!refreshed) {
        OD.toast('Nie wysłano pytania', 'Sprawdź aktualną wersję lub dostęp do pliku. Dodaj plik do czatu ponownie.', 'warning');
        return null;
      }
      chat.pinned = refreshed;
    }
    const ask = chat.draft; chat.draft = ''; chat.failed = 0;
    if (here() && OD.route.parts[1]) OD.replaceHash('#/czat');
    return start(ask);
  };
  // Opens the state where the record cannot be written and the question stays in the field.
  OD.showRecordingDown = (text = Q.koniec.ask) => { OD.recording = false; if (!here()) OD.go('#/czat'); OD.askQuestion(text); };
  OD.showModelMenu = () => { if (!here()) OD.go('#/czat'); document.querySelector('.c-model')?.click(); };

  // ----- Screen ------------------------------------------------------------------------------
  const STEPS = (run) => {
    const input = OD.runInputs(run)[0] || run.allCalls.find((call) => call.reads?.length)?.reads[0]; const a = run.allAttempts.find((x) => x.status === 'live');
    return [[`Zapisano zadanie <b class="mono">${run.id}</b>, ${clock(run.start)}`, 1], [run.stage > 1 && !input ? 'Bez zbiorów danych' : run.stage > 1 ? `Wybrano dane: ${esc(OD.inputLabel(input))}` : 'Wybieranie danych', 2], [a ? `Zapisano próbę: ${esc(OD.modelLabel(a.model))}` : 'Zapis próby z wersją modelu', 3], ['Model pisze odpowiedź', 4]];
  };
  const message = (run) => {
    const live = run.status === 'live'; const models = [...new Set(run.allAttempts.filter((a) => a.status !== 'err' && !/embed|rerank/.test(a.model)).map((a) => OD.modelLabel(a.model)))]; const data = OD.runInputs(run).map(OD.inputLabel);
    const body = live ? `<ol class="c-steps">${STEPS(run).map(([text, n]) => `<li class="${n <= run.stage ? 'done' : n === run.stage + 1 ? 'now' : ''}">${n <= run.stage ? ic('check') : '<i></i>'}<span>${text}</span></li>`).join('')}</ol>`
      : `${run.reply ? '<p>' + esc(run.reply) + '</p>' : '<tf-alert tone="warning" title="Brak odpowiedzi w czacie" message="Utracono połączenie z węzłem. Nie wiadomo, czy model zakończył pracę. Sprawdź przebieg przed ponowieniem."></tf-alert>'}<p class="c-from">${esc(models.join(', '))}${data.length ? ` · ${esc(data.join('; '))}` : ' · bez zbiorów danych'}</p>`;
    const links = `<div class="c-links"><tf-button variant="ghost" size="sm" icon="activity" data-keep data-go="#/zdarzenia/${run.id}">Pokaż w Zdarzeniach</tf-button>${OD.me().jobs ? `<tf-button variant="ghost" size="sm" icon="brain" data-keep data-go="#/ochrona/zadania/${run.id}">Otwórz zadanie AI</tf-button>` : ''}${live ? '' : `<span class="mono">${run.id}</span>`}</div>`;
    return `<article class="c-turn" data-run="${run.id}"><div class="c-question">Pytanie ${run.no} · ${OD.date(run.start)}, ${clock(run.start)}</div><p class="c-ask">${esc(run.ask)}</p><div class="c-ans">${body}${links}</div></article>`;
  };
  OD.chatScreen = (id) => {
    const target = id && OD.runs[id];
    if (id && (!target?.conv || !OD.isMine(target))) return { html: OD.denied() };
    if (target) chat.conv[OD.me().who] = target.conv;
    const conv = current(); const who = OD.me().who; const busy = conv?.runs.some((r) => r.status === 'live'); const list = mine();
    const tips = (FOR[who] || ['gwarancja', 'mail']).map((k) => Q[k]).filter(available).map((q) => q.ask);
    const html = `<div class="chat">${OD.backLink() ? `<div class="ev-back">${OD.backLink()}</div>` : ''}<header class="c-head"><div><h1 tabindex="-1">${esc(conv ? conv.title : 'Nowa rozmowa')}</h1><p>${conv ? `${esc(conv.where)} · ${OD.count(conv.runs.length, 'pytanie', 'pytania', 'pytań')}` : 'Zadaj pierwsze pytanie'}</p></div>${(list.length > 1 || (!conv && list.length)) ? `<tf-select class="c-pick" aria-label="Rozmowa">${conv ? '' : '<option value="new" selected>Nowa rozmowa</option>'}${list.map((c) => `<option value="${c.id}"${c === conv ? ' selected' : ''}>${esc(c.title)}</option>`).join('')}</tf-select>` : ''}${conv ? '<tf-button variant="secondary" size="sm" icon="plus" data-c="new">Nowa rozmowa</tf-button>' : ''}</header>
      <div class="c-log"><div class="c-in">${conv ? conv.runs.map(message).join('') : '<tf-empty-state icon="chat" title="O co chcesz zapytać?" message="Każde pytanie zapisze się w ewidencji, zanim ruszy model."></tf-empty-state>'}</div></div>
      <footer class="c-foot"><div class="c-in">${chat.failed ? `<tf-alert tone="danger" title="Nie uruchomiono zadania" message="Ewidencja zadań AI nie przyjmuje zapisów, więc model nie dostał pytania. Treść została w polu. Ostatnia próba: ${clock(chat.failed)}."></tf-alert>${OD.recording ? '' : '<tf-button variant="secondary" size="sm" data-c="recover" icon="restore">Przywróć zapis</tf-button>'}` : `<div class="c-tips">${tips.map((t) => `<tf-chip clickable variant="outline" status="neutral" data-tip="${esc(t)}" label="${esc(t)}"></tf-chip>`).join('')}</div>`}
        ${chat.pinned ? `<div class="pinned-file">${ic('file')}<span>${esc(chat.pinned.title)} · wersja ${chat.pinned.input.files[0].version}</span><tf-button size="sm" variant="ghost" data-c="unpin" icon="x" aria-label="Odłącz plik"></tf-button></div>` : ''}
        <div class="c-box"><tf-textarea rows="2" aria-label="Pytanie" placeholder="Zapytaj o umowy, zgłoszenia albo regulaminy" value="${esc(chat.draft)}"></tf-textarea><div class="c-bar"><tf-button class="c-model" variant="ghost" size="sm" icon="brain" trailing-icon="chevron-down" aria-haspopup="menu">${esc(OD.modelLabel(chat.model))}</tf-button><span class="grow"></span><tf-button variant="primary" size="sm" icon="play" data-c="send"${busy ? ' disabled' : ''}>${chat.failed ? 'Spróbuj ponownie' : 'Wyślij'}</tf-button></div></div></div></footer></div>`;
    return { html, mount: (main) => {
      const log = main.querySelector('.c-log'); const field = main.querySelector('tf-textarea');
      requestAnimationFrame(() => {
        if (!log.isConnected) return;
        const chosen = target && log.querySelector(`[data-run="${target.id}"]`);
        if (chosen) {
          chosen.classList.add('current-turn');
          log.scrollTop = chosen.getBoundingClientRect().top - log.getBoundingClientRect().top + log.scrollTop - 14;
        } else log.scrollTop = log.scrollHeight;
      });
      const ready = () => main.querySelector('[data-c="send"]').toggleAttribute('disabled', !!busy || !field.value.trim());
      ready();
      field.addEventListener('input', () => { chat.draft = field.value; ready(); });
      field.addEventListener('keydown', (e) => { if (e.key === 'Enter' && !e.shiftKey && !busy) { e.preventDefault(); chat.draft = field.value; OD.askQuestion(); } });
      main.querySelector('.c-pick')?.addEventListener('change', (e) => { if (e.detail?.value) { chat.pinned = null; chat.conv[who] = e.detail.value; OD.replaceHash('#/czat'); OD.refresh(); } });
      main.firstElementChild.addEventListener('click', (e) => {
        const act = e.target.closest('[data-c]')?.dataset.c; const tip = e.target.closest('[data-tip]')?.dataset.tip; const pick = e.target.closest('.c-model');
        if (act === 'unpin') { chat.pinned = null; chat.draft = ''; OD.refresh(); }
        else if (tip) { chat.pinned = null; main.querySelector('.pinned-file')?.remove(); chat.draft = tip; field.value = tip; ready(); field.querySelector('textarea')?.focus(); }
        else if (act === 'recover') {
          OD.recording = true;
          chat.failed = 0;
          OD.refresh();
          OD.toast('Przywrócono zapis', 'Możesz wysłać zachowane pytanie.');
        }
        else if (act === 'send' && !busy) { chat.draft = field.value; OD.askQuestion(); }
        else if (act === 'new') { chat.pinned = null; chat.conv[who] = 'new'; chat.failed = 0; OD.replaceHash('#/czat'); OD.refresh(); }
        else if (pick) {
          document.querySelector('#models')?.remove();
          const menu = document.createElement('tf-menu'); menu.id = 'models'; menu.setAttribute('heading', 'Model do tego pytania'); menu.setAttribute('placement', 'bottom-start');
          menu.innerHTML = `${MODELS.map(([m, node]) => `<tf-menu-item action="${m}" checked="${m === chat.model}" hint="Wersja ${esc(OD.MODELS[m].ver)}, węzeł ${node}">${esc(OD.MODELS[m].name)}</tf-menu-item>`).join('')}<tf-menu-item action="none" icon="lock" disabled hint="Zablokowany. Dostawca nie podaje wersji, więc nie da się jej zapisać w ewidencji.">Model zewnętrzny, wersja nieznana</tf-menu-item>`;
          document.body.appendChild(menu); menu.anchor = pick;
          menu.addEventListener('action', (ev) => { if (ev.detail.action in OD.MODELS) { chat.model = ev.detail.action; chat.draft = field.value; OD.refresh(); } });
          menu.addEventListener('close', () => setTimeout(() => menu.remove(), 300));
          requestAnimationFrame(() => menu.open());
        }
      });
    } };
  };
})();
