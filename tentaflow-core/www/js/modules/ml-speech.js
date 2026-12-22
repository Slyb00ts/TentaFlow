// ============ File: ml-speech.js - Speech collection, review and local training ============
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { Router } from '/js/router.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-textarea.js';

async function request(op, args = {}) {
  const result = await ApiBinary.one('mlStudioSpeechRequest', { op, ...args });
  return JSON.parse(result.resultJson);
}

function bind(host, selector, action) {
  const button = host.querySelector(selector);
  button.addEventListener('click', async () => {
    if (button.hasAttribute('disabled')) return;
    button.setAttribute('disabled', '');
    try {
      await action();
    } catch (error) {
      toast(error.message, 'error');
    } finally {
      button.removeAttribute('disabled');
    }
  });
}

function section(host) {
  const root = document.createElement('section');
  root.className = 'ml-speech';
  root.innerHTML = '<tf-spinner></tf-spinner>';
  host.replaceChildren(root);
  return root;
}

function showError(root, error) {
  root.textContent = error.message;
}

export async function speechSettings(host) {
  const root = section(host);
  try {
    const { projects, settings } = await request('settings');
    const selected = projects.find(p => p.id === settings?.project);
    root.innerHTML = `
      <div class="card">
        <h3>Próbki mowy dla ML Studio</h3>
        <p>Ustawienia dotyczą Twojego konta na tym węźle. Zapis obejmuje nowe wypowiedzi wraz z wynikiem rozpoznawania mowy.</p>
        <div class="ml-speech-row">
          <tf-toggle id="speech-meeting" label="Spotkania, na które zapraszam bota"></tf-toggle>
          <tf-toggle id="speech-chat" label="Moje wypowiedzi w czacie audio"></tf-toggle>
        </div>
        <p class="form-hint">Na spotkaniach zapisywane są też wypowiedzi innych uczestników, również bez wywołania bota. Przed włączeniem poinformuj uczestników i uzyskaj potrzebne zgody. Właściciel i edytorzy projektu mogą odsłuchiwać nagrania. Wyłączenie zatrzymuje nowy zapis. Zebrane próbki możesz usunąć w projekcie.</p>
        <div class="ml-speech-row">
          <tf-select id="speech-project" aria-label="Projekt ML Studio">
            <option value="">Wybierz projekt vision/audio</option>
            ${projects.map(p => `<option value="${escapeAttr(p.id)}">${escapeHtml(p.name)}</option>`).join('')}
          </tf-select>
          <tf-button id="speech-open" variant="outline">Otwórz ML Studio</tf-button>
        </div>
        <div class="ml-speech-row">
          <tf-input id="speech-name" placeholder="Nazwa nowego projektu"></tf-input>
          <tf-button id="speech-create" variant="outline" icon="plus">Utwórz projekt audio</tf-button>
        </div>
        <div class="ml-speech-row">
          <tf-button id="speech-save" variant="primary">Zapisz ustawienia</tf-button>
          <span id="speech-status" role="status"></span>
        </div>
      </div>`;
    const project = root.querySelector('#speech-project');
    const meeting = root.querySelector('#speech-meeting');
    const chat = root.querySelector('#speech-chat');
    const status = root.querySelector('#speech-status');
    meeting.checked = !!settings?.meeting;
    chat.checked = !!settings?.chat;
    project.value = selected?.id || '';
    status.textContent = settings && !selected ? 'Projekt jest niedostępny. Zmień projekt lub wyłącz zapis.' :
      selected ? 'Zapis do projektu „' + selected.name + '”' : 'Zapis wyłączony';
    root.addEventListener('change', () => { status.textContent = 'Niezapisane zmiany'; });
    bind(root, '#speech-open', () => Router.navigate('ml-studio', project.value ? { projectId: project.value } : {}));
    bind(root, '#speech-create', async () => {
      const name = root.querySelector('#speech-name').value.trim();
      if (!name) throw new Error('Podaj nazwę projektu');
      const result = await ApiBinary.one('mlStudioProjectCreateRequest', {
        name, description: '', projectType: 'ft_vision_audio',
      });
      const id = result.project.projectId;
      projects.push({ id, name });
      project.setOptions([{ value: '', label: 'Wybierz projekt vision/audio' },
        ...projects.map(p => ({ value: p.id, label: p.name }))], id);
      root.querySelector('#speech-name').value = '';
      status.textContent = 'Utworzono projekt. Zapisz ustawienia, aby zatwierdzić wybór.';
    });
    bind(root, '#speech-save', async () => {
      if ((meeting.checked || chat.checked) && !project.value) throw new Error('Wybierz projekt');
      await request('configure', { project: project.value, meeting: meeting.checked, chat: chat.checked });
      await speechSettings(host);
      toast('Zapisano ustawienia zbierania próbek', 'success');
    });
  } catch (error) {
    showError(root, error);
  }
}

const states = { pending: 'Do sprawdzenia', approved: 'Zatwierdzone', rejected: 'Odrzucone', all: 'Wszystkie' };
const localTime = value => new Date(value.replace(' ', 'T') + 'Z').toLocaleString();

export async function reviewSpeech(host, project, state = 'pending', pages = [0]) {
  const root = section(host);
  try {
    const { rows, counts, more } = await request('list', { project, state, before: pages.at(-1) });
    root.innerHTML = `
      <div class="ml-speech-row">
        <tf-select id="speech-state" aria-label="Status fragmentu">${Object.entries(states).map(([v, label]) =>
          `<option value="${v}">${label}</option>`).join('')}</tf-select>
        <span id="speech-summary">${counts.pending} do sprawdzenia · ${counts.approved} zatwierdzonych · ${counts.total} ogółem</span>
        <tf-button id="speech-refresh" variant="outline" icon="refresh">Odśwież</tf-button>
      </div>
      ${rows.length ? '' : '<div class="card">Brak fragmentów w tym widoku. Wybierz inny filtr lub włącz zbieranie próbek w ustawieniach konta.</div>'}
      <div id="speech-clips"></div>
      <div class="ml-speech-row">
        <tf-button id="speech-previous" variant="outline">Nowsze</tf-button>
        <span>Strona ${pages.length}</span>
        <tf-button id="speech-next" variant="outline">Starsze</tf-button>
      </div>`;
    const filter = root.querySelector('#speech-state');
    filter.value = state;
    const load = (next, history) => reviewSpeech(host, project, next, history);
    filter.addEventListener('change', () => load(filter.value));
    bind(root, '#speech-refresh', () => load(state));
    bind(root, '#speech-previous', () => load(state, pages.slice(0, -1)));
    bind(root, '#speech-next', () => load(state, [...pages, rows.at(-1).id]));
    root.querySelector('#speech-previous').toggleAttribute('disabled', pages.length === 1);
    root.querySelector('#speech-next').toggleAttribute('disabled', !more);
    for (const row of rows) {
      const clip = document.createElement('article');
      clip.className = 'card';
      clip.innerHTML = `
        <div class="ml-speech-row">
          <strong>${row.source === 'meeting' ? 'Meeting Bot' : 'Czat audio'}</strong>
          <span>${localTime(row.at)} · ${(row.ms / 1000).toFixed(2)} s · ${escapeHtml(row.model)} · ${escapeHtml(row.language)}</span>
          <tf-chip label="${states[row.state]}"></tf-chip>
        </div>
        <div class="ml-speech-row">
          <tf-button data-play variant="outline" icon="play">Odsłuchaj</tf-button>
          <audio hidden controls preload="none"></audio>
        </div>
        <div class="form-hint">Oryginalny wynik STT</div>
        <p class="ml-speech-text"></p>
        ${row.comparisonModel ? `<div class="form-hint">Dla porównania · ${escapeHtml(row.comparisonModel)}</div>
          <p class="ml-speech-text">${escapeHtml(row.comparisonText ?? 'Porównanie niedostępne')}</p>` : ''}
        <tf-textarea rows="2" label="Poprawiona transkrypcja" aria-label="Poprawiona transkrypcja"></tf-textarea>
        <div class="ml-speech-row">
          <tf-button data-approved variant="primary" icon="check">Zatwierdź do treningu</tf-button>
          <tf-button data-pending variant="outline">Zapisz szkic</tf-button>
          <tf-button data-rejected variant="ghost">Odrzuć</tf-button>
          <tf-button data-delete variant="ghost" icon="trash">Usuń</tf-button>
        </div>`;
      root.querySelector('#speech-clips').append(clip);
      clip.querySelector('.ml-speech-text').textContent = row.original || 'Brak rozpoznanego tekstu';
      const text = clip.querySelector('tf-textarea');
      text.value = row.text;
      const audio = clip.querySelector('audio');
      bind(clip, '[data-play]', async () => {
        if (!audio.src) {
          const result = await request('audio', { project, id: row.id });
          if (!clip.isConnected) return;
          audio.src = 'data:audio/wav;base64,' + result.wav;
          audio.hidden = false;
        }
        root.querySelectorAll('audio').forEach(el => { if (el !== audio) el.pause(); });
        audio.currentTime = 0;
        await audio.play();
      });
      const mutate = async (op, changes) => {
        await request(op, { project, id: row.id, revision: row.revision, ...changes });
        if (!clip.isConnected) return;
        if (op === 'delete' || (state !== 'all' && changes.state !== state)) {
          clip.remove();
        } else {
          row.revision++;
          clip.querySelector('tf-chip').setAttribute('label', states[changes.state]);
        }
        if (!root.querySelector('article')) await load(state, pages);
        else {
          if (row.state === 'approved') counts.approved--;
          if (row.state === 'pending') counts.pending--;
          if (changes.state === 'approved') counts.approved++;
          if (changes.state === 'pending') counts.pending++;
          if (op === 'delete') counts.total--;
          row.state = changes.state;
          root.querySelector('#speech-summary').textContent =
            `${counts.pending} do sprawdzenia · ${counts.approved} zatwierdzonych · ${counts.total} ogółem`;
        }
        toast(op === 'delete' ? 'Usunięto fragment' : 'Zapisano fragment', 'success');
      };
      for (const next of ['approved', 'pending', 'rejected']) {
        bind(clip, '[data-' + next + ']', () => mutate('review', { state: next, text: text.value }));
      }
      bind(clip, '[data-delete]', async () => {
        if (await confirmDialog({ title: 'Usunąć fragment z projektu?', lead: 'Usuniesz nagranie, tekst STT i korektę. Historia rozmowy pozostanie bez zmian.', confirmLabel: 'Usuń' })) {
          await mutate('delete', {});
        }
      });
    }
  } catch (error) {
    showError(root, error);
  }
}

export async function trainSpeech(host, project, owner) {
  const root = section(host);
  root.innerHTML = `
    <div class="card">
      <h3>Trening rozpoznawania mowy · Whisper LoRA</h3>
      <p>Trening na tym węźle używa wyłącznie zatwierdzonych fragmentów do 30 sekund. Wymaga uv. Pierwsze uruchomienie pobiera zależności i model. Nagrania pozostają lokalnie. Wynikiem jest adapter LoRA, który nie zmienia aktywnego modelu.</p>
      <div class="ml-speech-row">
        <tf-select id="speech-base" aria-label="Model bazowy">${['tiny', 'base', 'small', 'large-v3-turbo'].map(size =>
          `<option value="openai/whisper-${size}">Whisper ${size}</option>`).join('')}</tf-select>
        <tf-input id="speech-language" label="Język" value="pl" maxlength="2"></tf-input>
        <tf-input id="speech-epochs" type="number" label="Epoki" min="1" max="10" value="1"></tf-input>
        <tf-button id="speech-start" variant="primary" disabled>Rozpocznij trening</tf-button>
      </div>
      <p id="speech-count"></p>
      ${owner ? `<div class="ml-speech-row">
        <tf-button id="speech-export" variant="outline" icon="download">Pobierz dane dla NeMo</tf-button>
        <span id="speech-export-status" role="status">ZIP z zatwierdzonymi plikami WAV i train.jsonl do treningu Parakeet</span>
      </div>` : ''}
    </div>
    <div id="speech-runs" aria-live="polite"></div>`;
  if (owner) bind(root, '#speech-export', async () => {
    const status = root.querySelector('#speech-export-status');
    status.textContent = 'Przygotowywanie archiwum…';
    try {
      const { jobId } = await ApiBinary.one('mlStudioProjectExportStartRequest', { projectId: project, speechOnly: true });
      while (root.isConnected) {
        const job = await ApiBinary.one('mlStudioProjectExportStatusRequest', { jobId });
        if (job.status === 'failed') throw new Error(job.error || 'Błąd eksportu');
        if (job.status === 'succeeded') {
          if (!job.signedUrl) throw new Error('Brak adresu pobierania');
          status.textContent = 'Archiwum gotowe';
          if (root.isConnected) window.location.href = job.signedUrl;
          return;
        }
        status.textContent = `Przygotowywanie nagrań · ${job.filesDone} / ${job.filesTotal}`;
        await new Promise(resolve => setTimeout(resolve, 1200));
      }
    } catch (error) {
      status.textContent = error.message;
    }
  });
  const start = root.querySelector('#speech-start');
  let timer;
  async function refresh() {
    clearTimeout(timer);
    if (!root.isConnected) return;
    try {
      const { approved, runs } = await request('runs', { project });
      const running = runs.some(run => run.status === 'running');
      root.querySelector('#speech-count').textContent = `Zatwierdzone fragmenty do treningu · ${approved}`;
      start.toggleAttribute('disabled', !approved || running);
      const results = root.querySelector('#speech-runs');
      results.innerHTML = runs.map(run => {
        const cfg = JSON.parse(run.config);
        const metrics = JSON.parse(run.metrics || '{}');
        const status = { running: 'W toku', succeeded: 'Ukończono', failed: 'Błąd', cancelled: 'Anulowano' }[run.status];
        return `<div class="card"><strong>${escapeHtml(cfg.base_model)} · ${escapeHtml(status || run.status)}</strong>
          <p>${localTime(run.at)} · ${cfg.samples} próbek · ${cfg.epochs} epok · ${escapeHtml(cfg.language)}</p>
          ${cfg.error ? `<p>${escapeHtml(cfg.error)}</p>` : ''}
          ${metrics.artifact_path ? `<p>Adapter · <code>${escapeHtml(metrics.artifact_path)}</code></p>` : ''}
          ${run.status === 'running' ? `<tf-button variant="outline" data-cancel="${escapeAttr(run.id)}">Anuluj trening</tf-button>` : ''}
        </div>`;
      }).join('');
      results.querySelectorAll('[data-cancel]').forEach(button => button.addEventListener('click', async () => {
        try {
          await ApiBinary.one('mlStudioTrainCancelRequest', { runId: button.dataset.cancel });
          button.setAttribute('disabled', '');
        } catch (error) { toast(error.message, 'error'); }
      }));
      if (running) timer = setTimeout(refresh, 4000);
    } catch (error) {
      showError(root.querySelector('#speech-runs'), error);
    }
  }
  start.addEventListener('click', async () => {
    if (start.hasAttribute('disabled')) return;
    start.setAttribute('disabled', '');
    try {
      await request('train', {
        project, model: root.querySelector('#speech-base').value,
        language: root.querySelector('#speech-language').value.trim().toLowerCase(),
        epochs: Number(root.querySelector('#speech-epochs').value),
      });
    } catch (error) { toast(error.message, 'error'); }
    await refresh();
  });
  await refresh();
}
