// =============================================================================
// File: modules/takeout.js
// Description: All data of the server as ordinary files in one folder
//              (`#/takeout`, opened from the settings). The server does the
//              work; this screen picks the place, starts, pauses and shows how
//              it is getting on, so it may be closed at any time.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { copyText } from '/js/lib/clipboard.js';
import { confirmDialog, showModalWindow } from '/js/lib/confirm-dialog.js';
import { patchInner } from '/js/lib/patch.js';
import { createRefresher } from '/js/lib/refresh.js';
import { pickDirectory } from '/js/modules/settings-storage.js';
import { refusal, refusalText, sizeText, T } from '/js/modules/takeout/words.js';
import { failedHtml, loadingHtml, missedListHtml, startHtml, workHtml } from '/js/modules/takeout/view.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-breadcrumb.js';
import '/js/components/tf-button.js';

const LOOK_EVERY_MS = 2000;

let root = null;
let refresher = null;
let state = null;

const fresh = () => ({
  /** The last takeout, also one that ended; `null` = there was none, `undefined` = not known yet. */
  takeout: undefined,
  /** The person wants a new one although there is another. */
  anew: false,
  survey: null, surveyFailed: false,
  place: null, refused: '',
  /** A request that changes something is on its way. */
  busy: false,
  /** Asked to pause; the server ends the piece it is writing first. */
  pausing: false,
});

const isUnfinished = () => ['paused', 'stopped'].includes(state.takeout?.phase);
const showsStart = () => state.takeout === null || state.anew;

const TakeoutScreen = {
  get title() { return T('screen'); },

  render: () => `
    <div class="takeout" data-role="takeout">
      <tf-breadcrumb>
        <tf-breadcrumb-item href="#/settings">${escapeHtml(I18n.t('settings.title'))}</tf-breadcrumb-item>
        <tf-breadcrumb-item current>${escapeHtml(T('screen'))}</tf-breadcrumb-item>
      </tf-breadcrumb>
      <div data-role="takeout-body">${loadingHtml()}</div>
    </div>`,

  async mount() {
    state = fresh();
    root = document.querySelector('[data-role="takeout-body"]');
    root.addEventListener('click', onClick);
    refresher = createRefresher({ run: look, intervalMs: LOOK_EVERY_MS });
    refresher.start();
    await look();
  },

  unmount() {
    refresher.dispose();
    refresher = null;
    root = null;
    state = null;
  },
};

function paint() {
  if (state.takeout === undefined) return;
  const html = showsStart() ? startHtml({ ...state, unfinished: isUnfinished() }) : workHtml(state.takeout, state);
  patchInner(root, html);
}

/** Asks for whatever the screen shows and may have changed since. */
async function look() {
  const here = state;
  try {
    const { takeout } = await ApiBinary.one('takeoutStatusRequest');
    if (state !== here) return;
    here.takeout = takeout ?? null;
    if (isUnfinished() || takeout?.phase === 'done') here.pausing = false;
  } catch (error) {
    console.error('[takeout]', error);
    if (state === here && here.takeout === undefined) root.innerHTML = failedHtml();
    return;
  }
  if (showsStart()) await Promise.all([askPlace(here), askSurvey(here)]);
  if (state === here) paint();
}

/** Where it would go: the place of the server until the person chooses one. */
async function askPlace(here, inside = null) {
  if (here.place || (here.refused && !inside)) return;
  try {
    const { place } = await ApiBinary.one('takeoutPlaceRequest', { inside });
    here.place = place;
    here.refused = '';
  } catch (error) {
    console.error('[takeout]', error);
    here.refused = refusal(error) || 'internal';
  }
}

async function askSurvey(here, again = false) {
  if ((here.survey || here.surveyFailed) && !again) return;
  try {
    const { survey } = await ApiBinary.one('takeoutSurveyRequest', { again });
    here.survey = survey ?? null;
  } catch (error) {
    console.error('[takeout]', error);
    here.surveyFailed = true;
  }
}

function onClick(event) {
  const act = event.target.closest('[data-act]')?.dataset.act;
  if (act) void ACTS[act]();
}

const ACTS = {
  async reload() {
    root.innerHTML = loadingHtml();
    await look();
  },

  async choose() {
    const here = state;
    const inside = await pickDirectory({ title: T('choose_title'), start: '/' });
    if (!inside || state !== here) return;
    here.place = null;
    here.refused = '';
    await askPlace(here, inside);
    if (state === here) paint();
  },

  async start() {
    if (isUnfinished() && !(await leaveUnfinished())) return;
    await change('takeoutStartRequest', { folder: state.place.folder, language: I18n.getLanguage() });
  },

  async pause() {
    const here = state;
    here.pausing = true;
    if (!(await change('takeoutPauseRequest'))) here.pausing = false;
  },

  resume: () => change('takeoutResumeRequest'),

  async anew() {
    state = { ...fresh(), takeout: state.takeout, anew: true };
    paint();
    // The sizes counted for the last one are old.
    await Promise.all([askPlace(state), askSurvey(state, true)]);
    if (state) paint();
  },

  back() {
    state.anew = false;
    paint();
  },

  async copy() {
    const copied = await copyText(state.takeout.folder);
    toast(copied ? I18n.t('common.copied') : T('copy_failed'), copied ? 'success' : 'error');
  },

  missed: () => showMissed(Number(state.takeout.missed)),
};

const leaveUnfinished = () => confirmDialog({
  title: T('leave_title'),
  lead: T('leave_text', {
    size: sizeText(state.takeout.parts.reduce((bytes, part) => bytes + Number(part.written), 0)),
    folder: state.takeout.folder,
  }),
  confirmLabel: T('leave_yes'),
  cancelLabel: I18n.t('common.cancel'),
  variant: 'primary',
});

/** Whether the server agreed. */
async function change(request, payload = {}) {
  const here = state;
  here.busy = true;
  paint();
  try {
    const { takeout } = await ApiBinary.action(request, payload);
    Object.assign(here, { takeout, anew: false });
    return true;
  } catch (error) {
    console.error('[takeout]', error);
    toast(refusalText(refusal(error)), 'error');
    return false;
  } finally {
    here.busy = false;
    if (state === here) paint();
  }
}

async function showMissed(count) {
  let missed;
  try {
    ({ missed } = await ApiBinary.one('takeoutMissedRequest'));
  } catch (error) {
    console.error('[takeout]', error);
    toast(refusalText(refusal(error)), 'error');
    return;
  }
  const win = document.createElement('tf-window');
  win.setAttribute('title', T('missed_title', { count }));
  win.setAttribute('buttons', 'close');
  win.setAttribute('width', '640');
  win.innerHTML = `
    <div slot="body">${missedListHtml(missed, count)}</div>
    <div slot="footer" class="takeout-window-foot"><tf-button variant="primary" data-act="close">${escapeHtml(I18n.t('common.close'))}</tf-button></div>`;
  const settle = showModalWindow(win, null, () => {});
  win.querySelector('[data-act="close"]').addEventListener('click', () => settle(null));
}

export default TakeoutScreen;
