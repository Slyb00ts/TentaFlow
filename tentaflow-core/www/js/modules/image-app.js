// ===== File: modules/image-app.js - an application that answers about a picture: making one, using one =====
//
// `#/image-app` makes a new one: a picture, a few words what to do with it, the answer. Published, it
// is a tile of the people it was given to, and `?instance=<id>` is the page they use. They bring a
// picture and nothing else; the instruction is never sent to them.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { byId, escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { askModel } from '/js/lib/ask-model.js';
import { renderMarkdown } from '/js/lib/md-lite.js';
import { pictureReaders } from '/js/lib/picture.js';
import { T } from './image-app/common.js';
import { publish } from './image-app/publish.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-picture.js';
import '/js/components/tf-progress-bar.js';
import '/js/components/tf-select.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-textarea.js';

// The limit of the server (`dispatch/image_apps.rs`).
const INSTRUCTION_MAX = 20_000;

// What was written and not published yet, by the id of the application (null for a new one). It
// outlives the screen, so a look at another one loses nothing, and it ends with the session.
const drafts = new Map();
ApiBinary.onSessionChange(() => drafts.clear());

// Grows with every page shown, so what comes back after the person went on is dropped.
let turn = 0;
let answer = null;

const ImageAppScreen = {
  get title() { return T('new'); },
  render() {
    return `<div id="img-root"><div class="img-busy"><tf-spinner size="md"></tf-spinner></div></div>`;
  },
  async mount(params) { await open(params ?? {}); },
  unmount() { leave(); },
};

function leave() {
  turn += 1;
  answer?.stop();
  answer = null;
}

/** Shows another page of this screen: the address changes and Back leads here again. */
function go(params) {
  Router.pushParams(params);
  open(params);
}

async function open(params) {
  leave();
  const mine = turn;
  const { instance: id, edit } = params;
  const known = () => mine === turn;
  try {
    const app = id ? await ApiBinary.one('imageAppsGetRequest', { id }) : null;
    if (!known()) return;
    if (id && !(edit && app.setup)) {
      const readers = await pictureReaders({ flowId: id });
      if (known()) drawUse(id, app, readers);
      return;
    }
    // Only who may publish may ask for the groups, so a person who may not learns it here.
    const [{ groups }, readers] = await Promise.all([ApiBinary.one('imageAppsGroupsRequest'), pictureReaders()]);
    if (known()) drawMake(id ?? null, app, groups, readers);
  } catch (err) {
    if (known()) drawFailure(err, () => open(params));
  }
}

function drawFailure(err, again) {
  const says = { NotFound: 'gone', PolicyDenied: 'denied' }[err.code];
  byId('img-root').innerHTML = `
    ${head({ title: T('new') })}
    <tf-alert tone="danger" live inline-actions message="${escapeAttr(says ? T(says) : T('error', { message: err.message }))}">
      ${says ? '' : `<div slot="actions"><tf-button variant="secondary" size="sm" id="img-again">${escapeHtml(T('again'))}</tf-button></div>`}
    </tf-alert>`;
  byId('img-again')?.addEventListener('click', again);
  bindBack();
}

function head({ title, about = '', actions = '', icon = 'image' }) {
  return `
    <tf-button variant="ghost" size="sm" icon="arrow-left" id="img-back">${escapeHtml(T('back'))}</tf-button>
    <div class="page-header">
      <div>
        <h1><svg class="icon"><use href="#i-${icon}"/></svg>${escapeHtml(title)}</h1>
        <div class="sub">${escapeHtml(about)}</div>
      </div>
      <div class="actions">${actions}</div>
    </div>`;
}

const bindBack = (to = () => Router.navigate('apps-home')) => byId('img-back').addEventListener('click', to);

const notice = (refusal) => (refusal ? `<tf-alert class="img-notice" tone="warning" message="${escapeAttr(refusal)}"></tf-alert>` : '');

// --- the answer -------------------------------------------------------------------

function answerHtml(hint) {
  const title = `<h2 class="img-heading">${escapeHtml(T('answer'))}</h2>`;
  const said = (text) => `${title}<p class="img-hint">${escapeHtml(text)}</p>`;
  if (!answer) return said(T('answer_empty'));
  if (answer.failure) return `${title}<tf-alert tone="danger" live message="${escapeAttr(answer.failure)}"></tf-alert>`;
  if (answer.sending !== null) return `${title}<tf-progress-bar size="sm" value="${Math.round(answer.sending * 100)}" label="${escapeAttr(T('sending'))}"></tf-progress-bar>`;
  const text = answer.text ? `<div class="chat-msg__txt img-text">${renderMarkdown(answer.text, { streaming: answer.running })}</div>` : '';
  if (answer.running) return `${title}${text}<div class="img-wait"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('looking'))}</div>`;
  return `${title}${text}${hint ? `<p class="img-hint">${escapeHtml(hint)}</p>` : ''}`;
}

/** Binds „Sprawdź”: `question()` gives what to ask, or null when something is still missing. */
function bindAsk(question, hint = '') {
  const button = byId('img-ask');
  const draw = () => {
    const running = !!answer?.running;
    byId('img-answer').innerHTML = answerHtml(hint);
    button.setAttribute('icon', running ? 'stop' : 'play');
    button.setAttribute('label', T(running ? 'stop' : 'check'));
  };
  button.addEventListener('click', () => {
    if (answer?.running) {
      answer.stop();
      answer = null;
      draw();
      return;
    }
    const asked = question();
    if (!asked) return;
    const started = askModel(asked, (now) => { if (answer === now) draw(); });
    answer = started;
    draw();
  });
  draw();
}

const askButton = (refusal) => `<div class="img-run"><tf-button variant="primary" icon="play" id="img-ask"${refusal ? ' disabled' : ''}></tf-button></div>`;

/** The picture to ask about; the field is brought into sight when there is none. */
function pictureOf(field) {
  if (field.picture) return field.picture;
  toast(T('picture_missing'), 'info');
  field.querySelector('[role="button"]')?.focus();
  return null;
}

// --- using one --------------------------------------------------------------------

function drawUse(id, app, { refusal }) {
  byId('img-root').innerHTML = `
    ${head({
    title: app.name,
    about: app.description,
    actions: app.setup ? `<tf-button variant="secondary" icon="edit" id="img-edit">${escapeHtml(T('edit'))}</tf-button>` : '',
  })}
    <div class="img-use">
      ${notice(refusal)}
      <section class="card img-card">
        <tf-picture id="img-picture"></tf-picture>
        ${askButton(refusal)}
      </section>
      <section class="card img-card" id="img-answer" aria-live="polite"></section>
    </div>`;
  bindBack();
  byId('img-edit')?.addEventListener('click', () => go({ instance: id, edit: '1' }));
  const field = byId('img-picture');
  bindAsk(() => {
    const picture = pictureOf(field);
    return picture && { flowId: id, modelId: '', userMessage: '', picture };
  });
}

// --- making one -------------------------------------------------------------------

function draftOf(id, app) {
  let draft = drafts.get(id);
  if (!draft) {
    const { instruction = '', model = '', groups = [] } = app?.setup ?? {};
    draft = { picture: null, instruction, model, name: app?.name ?? '', description: app?.description ?? '', groups: [...groups] };
    drafts.set(id, draft);
  }
  return draft;
}

function drawMake(id, app, groups, { models, refusal }) {
  const draft = draftOf(id, app);
  const gone = draft.model && !models.includes(draft.model) ? draft.model : '';
  const model = () => (models.includes(draft.model) ? draft.model : models[0]);
  byId('img-root').innerHTML = `
    ${head({
    title: app?.name ?? T('new'),
    icon: 'sparkles',
    about: T('new_sub'),
    actions: `<tf-button variant="secondary" icon="share" id="img-publish"${refusal ? ' disabled' : ''}>${escapeHtml(T('publish'))}</tf-button>`,
  })}
    ${notice(refusal)}
    <div class="img-make">
      <section class="card img-card">
        <tf-picture id="img-picture"></tf-picture>
        <tf-textarea id="img-instruction" rows="3" maxlength="${INSTRUCTION_MAX}" label="${escapeAttr(T('instruction'))}" placeholder="${escapeAttr(T('instruction_example'))}" value="${escapeAttr(draft.instruction)}"></tf-textarea>
        ${models.length ? `<tf-disclosure label="${escapeAttr(T('more'))}"${gone ? ' open' : ''}>
          <tf-select id="img-model" label="${escapeAttr(T('model'))}" hint="${escapeAttr(gone ? T('model_gone', { model: gone }) : T('model_hint'))}"></tf-select>
        </tf-disclosure>` : ''}
        ${askButton(refusal)}
      </section>
      <section class="card img-card" id="img-answer" aria-live="polite"></section>
    </div>`;
  bindBack(id ? () => go({ instance: id }) : undefined);
  byId('img-model')?.setOptions(models.map((name) => ({ value: name, label: name })), model());
  byId('img-model')?.addEventListener('change', (event) => { draft.model = event.detail.value; });

  const field = byId('img-picture');
  field.picture = draft.picture;
  field.addEventListener('change', (event) => { draft.picture = event.detail.picture; });
  const instruction = byId('img-instruction');
  instruction.addEventListener('input', () => {
    draft.instruction = instruction.value;
    instruction.removeAttribute('error');
  });
  const written = () => {
    if (draft.instruction.trim()) return true;
    instruction.setAttribute('error', T('instruction_missing'));
    instruction.focus();
    return false;
  };

  bindAsk(() => {
    const picture = pictureOf(field);
    return picture && written() ? { modelId: model(), userMessage: draft.instruction.trim(), picture } : null;
  }, T('try_again'));
  byId('img-publish').addEventListener('click', async () => {
    if (!written()) return;
    const mine = turn;
    const { picture: _shown, ...said } = draft;
    const published = await publish({ id, version: app?.setup.version, model: model(), draft: said, groups });
    Object.assign(draft, said, { model: draft.model });
    if (!published) return;
    drafts.delete(id);
    document.dispatchEvent(new CustomEvent('tf:apps-changed'));
    toast(T('published'), 'success');
    if (mine === turn) go({ instance: published });
  });
}

export default ImageAppScreen;
