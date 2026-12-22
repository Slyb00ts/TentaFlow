// ============ File: settings-user.js - Account preferences for voice chat, language and speech collection. ============
import { ASSET_MANIFEST } from '/js/generated/asset-manifest.js';
import { I18n, SUPPORTED_LANGS } from '/js/i18n.js';
import { speechSettings } from '/js/modules/ml-speech.js';
import { Router } from '/js/router.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeAttr, escapeHtml, toast } from '/js/utils.js';

// Peak envelopes of the bundled Polish VoxCPM2 samples.
const assistants = [
  { name: 'Jarvis', id: 'jarvis', bars: [5, 25, 19, 16, 16, 13, 16, 10, 4, 4, 4, 5, 13, 18, 26, 17, 19, 19, 18, 15, 15, 13, 18, 15, 12, 5, 5, 5, 5, 5, 5, 5, 5, 20, 20, 20, 20, 21, 18, 20, 18, 20, 19, 20, 18, 21, 17, 21, 19, 17, 17, 17, 15, 11] },
  { name: 'Doris', id: 'doris', bars: [4, 20, 24, 19, 16, 20, 9, 17, 15, 5, 12, 23, 24, 20, 20, 21, 23, 26, 24, 21, 18, 15, 14, 16, 7, 5, 5, 5, 5, 22, 24, 21, 23, 25, 22, 23, 23, 19, 19, 18, 21, 21, 21, 22, 9, 22, 21, 19, 16, 9, 17, 16, 6, 4] },
];

const previewsAvailable = assistants.every(a => ASSET_MANIFEST.includes('/assets/assistants/' + a.name + '.mp3'));
const label = key => I18n.t('settings_user.' + key);

function connectPlayer(track, tracks) {
  const row = track.parentElement;
  const play = row.querySelector('tf-button');
  const bars = row.querySelector('.wave').children;
  const clock = row.querySelector('time');
  function progress() {
    const fraction = track.currentTime / track.duration;
    for (let i = 0; i < bars.length; i++) {
      bars[i].classList.toggle('done', i < bars.length * fraction);
    }
    const seconds = Math.round(track.currentTime || track.duration || 0);
    clock.textContent = '0:' + String(seconds).padStart(2, '0');
  }
  function sync() {
    row.classList.toggle('playing', !track.paused);
    play.setAttribute('icon', track.paused ? 'play' : 'pause');
    play.setAttribute('aria-label', label(track.paused ? 'play' : 'pause') + ' · ' + track.dataset.name);
    progress();
  }
  play.addEventListener('click', async () => {
    if (!track.paused) return track.pause();
    for (const other of tracks) {
      if (other === track) continue;
      other.pause();
      other.currentTime = 0;
    }
    try {
      await track.play();
    } catch (error) {
      if (error.name !== 'AbortError') toast(label('audio_error'), 'error');
    }
  });
  track.onloadedmetadata = track.ontimeupdate = progress;
  track.onplay = track.onpause = sync;
  track.onended = () => { track.currentTime = 0; };
  sync();
}

async function connectAssistant(root) {
  const group = root.querySelector('tf-choice-group');
  const save = root.querySelector('#save-assistant');
  const status = root.querySelector('[role=status]');
  const tracks = root.querySelectorAll('audio');
  for (const track of tracks) connectPlayer(track, tracks);
  let saved;
  try {
    const preferences = await ApiBinary.one('mePreferencesGetRequest');
    if (!root.isConnected) return;
    byId('settings-user-email').value = preferences.email || '—';
    saved = preferences.assistant ?? 'jarvis';
  } catch (error) {
    status.textContent = error.message;
    return;
  }
  if (!root.isConnected) return;
  for (const card of group.cards) card.disabled = false;
  group.value = saved;
  let saving = false;
  function refresh(message) {
    group.inert = saving;
    save.toggleAttribute('disabled', saving || saved === group.value);
    const selected = assistants.find(a => a.id === group.value);
    status.textContent = label(message) + ' · ' + selected.name;
  }
  refresh('selected');
  group.addEventListener('change', () => {
    for (const track of tracks) track.pause();
    refresh('selected');
  });
  save.addEventListener('click', async () => {
    if (saving || saved === group.value) return;
    const assistant = group.value;
    saving = true;
    save.setAttribute('disabled', '');
    group.inert = true;
    try {
      const result = await ApiBinary.action('mePreferencesUpdateRequest', { assistant });
      if (result.assistant !== assistant) throw Error(label('save_error'));
      saved = assistant;
    } catch (error) {
      toast(error.message, 'error');
    } finally {
      saving = false;
      refresh(saved === assistant ? 'saved' : 'save_error');
    }
  });
}

const SettingsUserScreen = {
  render() {
    const options = SUPPORTED_LANGS.map(l =>
      `<option value="${l.code}"${l.code === I18n.getLanguage() ? ' selected' : ''}>${l.flag} ${escapeHtml(l.label)}</option>`
    ).join('');
    return `
      <div class="user-settings">
        <div class="page-header">
          <h1><svg class="icon"><use href="#i-settings"/></svg> ${escapeHtml(label('title'))}</h1>
          <div class="account-links">
            <tf-button id="settings-profile" variant="outline" icon="user">${escapeHtml(I18n.t('nav.profile'))}</tf-button>
            <tf-button id="settings-accounts" variant="outline" icon="key">${escapeHtml(I18n.t('nav.my_accounts'))}</tf-button>
          </div>
        </div>
        <section class="card">
          <tf-input id="settings-user-email" readonly label="${escapeAttr(I18n.t('users.field_email'))}"
            hint="${escapeAttr(label('email_hint'))}"></tf-input>
        </section>
        <section class="card assistant-picker" id="assistant-picker">
          <h3 class="card-title">${escapeHtml(label('assistant'))}</h3>
          <div class="form-hint">${escapeHtml(label('hint'))}</div>
          <div class="options">
            <tf-choice-group aria-label="${escapeAttr(label('assistant'))}">
              ${assistants.map(a => `<tf-choice-card disabled value="${a.id}" heading="${a.name}"
                description="${escapeAttr(label(a.id))}"></tf-choice-card>`).join('')}
            </tf-choice-group>
            ${previewsAvailable ? `<div class="players">
              ${assistants.map(a => `
                <div class="audio">
                  <tf-button icon="play" variant="ghost"></tf-button>
                  <div class="wave" aria-hidden="true">${a.bars.map(h => `<i style="height:${h}px"></i>`).join('')}</div>
                  <time></time>
                  <audio data-name="${a.name}" preload="metadata" src="/assets/assistants/${a.name}.mp3"></audio>
                </div>`).join('')}
            </div>` : ''}
          </div>
          <footer>
            <div class="status" role="status"></div>
            <tf-button id="save-assistant" variant="primary" disabled>${escapeHtml(label('save'))}</tf-button>
          </footer>
        </section>
        <section class="card">
          <div class="card-header"><h3 class="card-title">${escapeHtml(label('language_title'))}</h3></div>
          <div class="form-row">
            <span class="label">${escapeHtml(I18n.t('lang.label'))}</span>
            <tf-select id="settings-user-lang" aria-label="${escapeAttr(I18n.t('lang.label'))}">${options}</tf-select>
          </div>
          <div class="form-hint">${escapeHtml(label('language_hint'))}</div>
        </section>
        <div id="settings-user-speech"></div>
      </div>`;
  },
  mount() {
    byId('settings-profile').addEventListener('click', () => Router.navigate('profile'));
    byId('settings-accounts').addEventListener('click', () => Router.navigate('my-accounts'));
    void connectAssistant(byId('assistant-picker'));
    void speechSettings(byId('settings-user-speech'));
    byId('settings-user-lang').addEventListener('change', async (e) => {
      try {
        await I18n.setLanguage(e.target.value);
        toast(label('save_ok'), 'success');
      } catch (err) {
        toast(label('save_error') + ' · ' + err.message, 'error');
      }
    });
  },
  unmount() {
    for (const track of document.querySelectorAll('#assistant-picker audio')) track.pause();
  },
};

export default SettingsUserScreen;
