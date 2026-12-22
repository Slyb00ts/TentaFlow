// ============ File: ml-speech.js - Speech collection, review and local training ============
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { trainerModels } from '/js/modules/ml-studio-engines.js';
import { mlProblem } from '/js/modules/ml-studio-problems.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-textarea.js';

const t = (key, vars) => I18n.t(`ml_studio.speech.${key}`, vars);
const tr = (key, vars) => escapeHtml(t(key, vars));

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
      toast(mlProblem(error), 'error', 9000);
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
  root.textContent = mlProblem(error);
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

const states = ['pending', 'approved', 'rejected', 'deleted', 'all'];
const localTime = value => value ? new Date(value.replace(' ', 'T') + 'Z').toLocaleString(I18n.getLanguage()) : t('unknown_time');
const person = name => name || t('unknown_person');
const summary = counts => t('summary', counts);

/// Who did what with a sample and when. Read when somebody opens it, and again after a change.
function history(card, project, sample) {
  const box = card.querySelector('tf-disclosure');
  const list = box.querySelector('ol');
  let read = false;
  const load = async () => {
    if (read || !box.open) return;
    read = true;
    try {
      const { rows } = await request('history', { project, id: sample });
      list.innerHTML = rows.map(row => `<li>
        <strong>${tr('state_' + row.state)}</strong> <span>${escapeHtml(localTime(row.at))} · ${escapeHtml(person(row.by))}</span>
        ${row.text ? `<p class="ml-speech-text">${escapeHtml(row.text)}</p>` : ''}</li>`).join('');
    } catch (error) {
      read = false;
      list.textContent = mlProblem(error);
    }
  };
  box.addEventListener('toggle', load);
  return () => { read = false; return load(); };
}

const historyBox = () => `<tf-disclosure label="${escapeAttr(I18n.t('governance.history'))}"><ol class="ml-speech-history"></ol></tf-disclosure>`;

function erased(row) {
  return `
    <div class="ml-speech-row">
      <strong>${tr('erased')}</strong>
      <span>${escapeHtml(localTime(row.at))} · ${escapeHtml(person(row.by))}</span>
    </div>
    ${historyBox()}`;
}

export async function reviewSpeech(host, project, state = 'pending', pages = [0]) {
  const root = section(host);
  try {
    const { rows, counts, more } = await request('list', { project, state, before: pages.at(-1) });
    root.innerHTML = `
      <div class="ml-speech-row">
        <tf-select id="speech-state" aria-label="${escapeAttr(t('state'))}">${states.map(value =>
          `<option value="${value}">${tr('state_' + value)}</option>`).join('')}</tf-select>
        <span id="speech-summary">${escapeHtml(summary(counts))}</span>
        <tf-button id="speech-refresh" variant="outline" icon="refresh">${escapeHtml(I18n.t('ml_studio.refresh'))}</tf-button>
      </div>
      ${rows.length ? '' : `<div class="card">${tr(state === 'deleted' ? 'none_deleted' : 'none')}</div>`}
      <div id="speech-clips"></div>
      <div class="ml-speech-row">
        <tf-button id="speech-previous" variant="outline">${tr('newer')}</tf-button>
        <span>${tr('page', { page: pages.length })}</span>
        <tf-button id="speech-next" variant="outline">${tr('older')}</tf-button>
      </div>`;
    const filter = root.querySelector('#speech-state');
    filter.value = state;
    const load = (next, visited) => reviewSpeech(host, project, next, visited);
    filter.addEventListener('change', () => load(filter.value));
    bind(root, '#speech-refresh', () => load(state));
    bind(root, '#speech-previous', () => load(state, pages.slice(0, -1)));
    bind(root, '#speech-next', () => load(state, [...pages, rows.at(-1).id]));
    root.querySelector('#speech-previous').toggleAttribute('disabled', pages.length === 1);
    root.querySelector('#speech-next').toggleAttribute('disabled', !more);
    for (const row of rows) {
      const clip = document.createElement('article');
      clip.className = 'card';
      root.querySelector('#speech-clips').append(clip);
      if (state === 'deleted') {
        clip.innerHTML = erased(row);
        history(clip, project, row.sample);
        continue;
      }
      clip.innerHTML = `
        <div class="ml-speech-row">
          <strong>${tr(row.source === 'meeting' ? 'source_meeting' : 'source_chat')}</strong>
          <span>${escapeHtml(localTime(row.at))} · ${(row.ms / 1000).toFixed(2)} s · ${escapeHtml(row.model)} · ${escapeHtml(row.language)}</span>
          <tf-chip label="${escapeAttr(t('state_' + row.state))}"></tf-chip>
        </div>
        <div class="ml-speech-row">
          <tf-button data-play variant="outline" icon="play">${tr('play')}</tf-button>
          <audio hidden controls preload="none"></audio>
        </div>
        <div class="form-hint">${tr('original')}</div>
        <p class="ml-speech-text">${escapeHtml(row.original || t('no_text'))}</p>
        ${row.comparisonModel ? `<div class="form-hint">${tr('compared', { model: row.comparisonModel })}</div>
          <p class="ml-speech-text">${escapeHtml(row.comparisonText ?? t('not_compared'))}</p>` : ''}
        <tf-textarea rows="2" label="${escapeAttr(t('transcript'))}" aria-label="${escapeAttr(t('transcript'))}"></tf-textarea>
        <div class="ml-speech-row">
          <tf-button data-approved variant="primary" icon="check">${tr('approve')}</tf-button>
          <tf-button data-pending variant="outline">${tr('save_draft')}</tf-button>
          <tf-button data-rejected variant="ghost">${tr('reject')}</tf-button>
          <tf-button data-delete variant="ghost" icon="trash">${tr('delete')}</tf-button>
        </div>
        ${historyBox()}`;
      const changed = history(clip, project, row.id);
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
          clip.querySelector('tf-chip').setAttribute('label', t('state_' + changes.state));
          void changed();
        }
        if (!root.querySelector('article')) await load(state, pages);
        else {
          if (row.state === 'approved') counts.approved--;
          if (row.state === 'pending') counts.pending--;
          if (changes.state === 'approved') counts.approved++;
          if (changes.state === 'pending') counts.pending++;
          if (op === 'delete') counts.total--;
          row.state = changes.state;
          root.querySelector('#speech-summary').textContent = summary(counts);
        }
        toast(t(op === 'delete' ? 'erased' : 'saved'), 'success');
      };
      for (const next of ['approved', 'pending', 'rejected']) {
        bind(clip, '[data-' + next + ']', () => mutate('review', { state: next, text: text.value }));
      }
      bind(clip, '[data-delete]', async () => {
        if (await confirmDialog({ title: t('delete_title'), lead: t('delete_lead'), confirmLabel: t('delete') })) {
          await mutate('delete', {});
        }
      });
    }
  } catch (error) {
    showError(root, error);
  }
}

const modelName = id => trainerModels('speech').find(([known]) => known === id)?.[1] ?? id;

/// What a training ran on. Paths, digests and versions stay out of the list itself.
function technical(run) {
  const rows = [
    ['revision', run.revision], ['weights', run.weights], ['adapter', run.adapter], ['loss', run.loss?.toLocaleString(I18n.getLanguage(), { maximumFractionDigits: 4 })], ['seed', run.seed],
    ['device', run.device], ['libraries', Object.entries(run.libraries ?? {}).map(entry => entry.join(' ')).join(', ')],
  ].filter(([, value]) => value != null && value !== '');
  if (!rows.length) return '';
  return `<tf-disclosure label="${escapeAttr(I18n.t('governance.technical'))}"><dl class="ml-speech-facts">${rows.map(([key, value]) =>
    `<dt>${tr('fact_' + key)}</dt><dd>${escapeHtml(value)}</dd>`).join('')}</dl></tf-disclosure>`;
}

function runCard(run) {
  return `<div class="card">
    <div class="ml-speech-row">
      <strong>${escapeHtml(modelName(run.model))}</strong>
      <tf-chip label="${escapeAttr(t('run_' + run.status))}"></tf-chip>
      <span>${escapeHtml(localTime(run.at))} · ${escapeHtml(person(run.by))}</span>
    </div>
    <p>${tr('run_facts', { samples: run.samples, epochs: run.epochs, language: run.language })}</p>
    ${run.error ? `<p>${escapeHtml(mlProblem(run.error))}</p>` : ''}
    ${technical(run)}
    ${run.status === 'running' ? `<div class="ml-speech-row"><tf-button variant="outline" data-cancel="${escapeAttr(run.id)}">${tr('cancel')}</tf-button></div>` : ''}
  </div>`;
}

export async function trainSpeech(host, project, owner) {
  const root = section(host);
  root.innerHTML = `
    <div class="card">
      <h3>${tr('train_title')}</h3>
      <p>${tr('train_text')}</p>
      <p class="form-hint">${tr('train_protection', { mode: I18n.t('governance.mode_strict') })}</p>
      <div class="ml-speech-row">
        <tf-select id="speech-base" aria-label="${escapeAttr(t('base_model'))}">${trainerModels('speech').map(([id, name]) =>
          `<option value="${escapeAttr(id)}">${escapeHtml(name)}</option>`).join('')}</tf-select>
        <tf-input id="speech-language" label="${escapeAttr(t('language'))}" value="pl" maxlength="2"></tf-input>
        <tf-input id="speech-epochs" type="number" label="${escapeAttr(t('epochs'))}" min="1" max="10" value="1"></tf-input>
        <tf-button id="speech-start" variant="primary" disabled>${tr('start')}</tf-button>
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
      status.textContent = mlProblem(error);
    }
  });
  const start = root.querySelector('#speech-start');
  let timer;
  let shown;
  async function refresh() {
    clearTimeout(timer);
    if (!root.isConnected) return;
    try {
      const { approved, runs } = await request('runs', { project });
      const running = runs.some(run => run.status === 'running');
      root.querySelector('#speech-count').textContent = t('approved_count', { count: approved });
      start.toggleAttribute('disabled', !approved || running);
      const results = root.querySelector('#speech-runs');
      // Drawn anew only after a change, so that opened details stay open.
      const drawn = runs.map(runCard).join('');
      if (drawn !== shown) {
        shown = drawn;
        results.innerHTML = drawn;
        results.querySelectorAll('[data-cancel]').forEach(button => button.addEventListener('click', async () => {
          try {
            await ApiBinary.one('mlStudioTrainCancelRequest', { runId: button.dataset.cancel });
            button.setAttribute('disabled', '');
          } catch (error) { toast(mlProblem(error), 'error', 9000); }
        }));
      }
      if (running) timer = setTimeout(refresh, 4000);
    } catch (error) {
      shown = undefined;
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
    } catch (error) { toast(mlProblem(error), 'error', 9000); }
    await refresh();
  });
  await refresh();
}
