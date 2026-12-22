// ============ File: training.js - Review the entire protected output before creating a separate training dataset. ============

import { I18n } from '/js/i18n.js';
import { escapeHtml as e, toast } from '/js/utils.js';
import { Router } from '/js/router.js';
import { protectionStop } from '/js/lib/protection-stop.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import '/js/components/tf-spinner.js';
import { assess, assessmentLink, entryOf } from '../data-assessment.js';
import { connectData } from './api.js';
import { area, banner, btn, card, chip, facts, iconBtn, label, message, named, on, problem, select, t, technical, text, tr, value } from './widgets.js';

const stages = ['copy_settings', 'copy_review', 'copy_approval'];
/// The formats a copy can be made of, and so the only ones a copy can have.
const formats = ['csv', 'jsonl'];

/// How long until a held copy is asked about again: soon while it is being checked, later
/// where only a person can change the answer.
const CHECKING_MS = 5_000;
const DECIDING_MS = 30_000;

/// Copies being created, by their source. Core works on when the form that asked is gone,
/// so the next form of the same project shows the work instead of offering it again.
const creations = new Map();
/// The copy created last, until a screen that lists it has said so.
let made;

/// Where the reader stands: what is chosen, what must be read, what is decided.
function progress(host, current) {
  host.querySelector('[data-stages]').innerHTML = stages.map((key, index) =>
    `<li ${index === current ? 'aria-current="step"' : ''} class="${index < current ? 'done' : ''}"><span>${index + 1}</span>${tr(key)}</li>`).join('');
}

/// Shows the whole card, or the step that has just changed where a small window cannot
/// hold it all. The page stays still when both are already in view.
function reveal(step) {
  for (const part of [step.closest('.dg-training'), step]) part.scrollIntoView({ block: 'nearest' });
}

/// Says what is being done and how long it has taken. Nobody knows how much is left, so no
/// share of the work is given, and no time either where it began unseen (`since` is null).
/// It stands until it is removed.
function working(place, sentence, since = Date.now()) {
  const sign = document.createElement('div');
  sign.className = 'dg-banner info';
  sign.innerHTML = `<p><tf-spinner size="xs" aria-hidden="true"></tf-spinner> <span role="status">${e(sentence)}</span>
    <span data-time aria-hidden="true"></span></p>`;
  if (since === null) {
    place.append(sign);
    return sign;
  }
  const tick = () => {
    const seconds = Math.floor((Date.now() - since) / 1000);
    sign.querySelector('[data-time]').textContent = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
  };
  tick();
  place.append(sign);
  const timer = setInterval(() => (sign.isConnected ? tick() : clearInterval(timer)), 1000);
  return sign;
}

/// The trainer of tabular data has one name in the protection profiles and another on the
/// card it is chosen by, so a reader who has to match the two gets both.
const trainer = (engine) => [label('training_', engine), engine === 'rust' && I18n.t('ml_studio.tab_train.engine_rust')]
  .filter(Boolean).join(' · ');

/// Says at `place` whether a training may start on the dataset chosen beside it, and tells
/// `hold` when it may not. Only an approved copy is ever held: until its own content has been
/// checked, then until nothing in it speaks against the training, and always on an engine it
/// was not approved for. Core refuses such a training by itself, so an answer that did not
/// come holds nothing back.
/// Returns what to call with the dataset and the engine, where the screen has one: after
/// every change of either, and once more when Core has refused the training.
export function followCopy(place, hold = () => {}) {
  place.dataset.copyState = '';
  let api;
  let chosen;
  let wanted;
  /// The engine a cleared copy was approved for.
  let approved;
  let timer;
  let said = '';
  let pause = 0;

  /// An answer that repeats itself is not announced again.
  function say(sentence, draw) {
    if (sentence === said) return;
    said = sentence;
    place.replaceChildren();
    if (sentence) draw();
  }

  /// A copy is ready for the engine it was approved for and for no other.
  function judge() {
    const elsewhere = Boolean(approved && wanted && approved !== wanted);
    hold(elsewhere);
    const sentence = approved
      ? t(elsewhere ? 'copy_other_engine' : 'copy_ready', { engine: trainer(elsewhere ? wanted : approved), approved: trainer(approved) })
      : '';
    say(sentence, () => { place.innerHTML = banner(sentence, '', elsewhere ? 'warning' : 'info'); });
  }

  /// The decision is made in the catalogue; whoever may read it gets the way there.
  async function refuse(dataset, sentence) {
    place.innerHTML = banner(sentence);
    const sign = place.firstElementChild;
    const found = await assess(api.me, 'ml_dataset', dataset.projectId, [{ id: dataset.datasetId }]);
    const link = found && assessmentLink(api.me, () => entryOf(found, dataset.datasetId), { labelled: true });
    if (link && sign.isConnected) sign.append(link);
  }

  async function ask(dataset) {
    let releases = [];
    let reason = '';
    try {
      api ??= await connectData();
      ({ releases } = await api.send('TrainingTargets', { datasetId: dataset.datasetId }));
    } catch (error) {
      reason = String(error?.message ?? error);
    }
    if (chosen !== dataset || !place.isConnected) return;
    const stopped = protectionStop(reason);
    if (stopped) {
      const checking = reason.includes('(training_copy_unchecked)');
      pause = checking ? CHECKING_MS : DECIDING_MS;
      approved = undefined;
      hold(true);
      say(stopped, () => (checking ? working(place, stopped, null) : refuse(dataset, stopped)));
    } else if (!reason) {
      pause = 0;
      approved = releases.find((r) => r.scope !== dataset.datasetId)?.target;
      judge();
    }
    // A copy that is held stays held, and is asked about again, when no answer came.
    if (pause) timer = setTimeout(ask, pause, dataset);
  }

  return (dataset, engine) => {
    clearTimeout(timer);
    wanted = engine;
    if (dataset?.datasetId !== chosen?.datasetId) {
      pause = 0;
      approved = undefined;
      judge();
    } else if (approved) {
      // What is known already answers for another engine before Core does.
      judge();
    }
    // A new object each time: the answer to an earlier question is told apart by it.
    chosen = dataset && { ...dataset };
    if (chosen && formats.includes(chosen.kind)) ask(chosen);
  };
}

/// Has Core create the copy, and hands the outcome to the form that shows the work by then.
/// `shown` is the form that asked: its own button reports a failure while it is there.
async function create(source, shown, request) {
  const creation = { since: Date.now(), shown };
  creations.set(source.datasetId, creation);
  let copy;
  try {
    // Where this very result was approved before, Core answers with that copy and keeps no second one.
    const { datasets: before } = await ApiBinary.one('mlStudioDatasetsListRequest', { projectId: source.projectId });
    const { id } = await request();
    copy = { id, existing: before.some((d) => d.datasetId === id) };
  } catch (error) {
    if (creation.shown.root.isConnected) creation.shown.failed?.(error);
    else toast(problem(error), 'error', 9000);
    throw error;
  } finally {
    creations.delete(source.datasetId);
  }
  toast(t(copy.existing ? 'copy_known' : 'copy_saved'), copy.existing ? 'info' : 'success', 9000);
  const { root, created } = creation.shown;
  made = { ...copy, chosen: root.isConnected };
  if (made.chosen) await created(copy.id);
}

function preview(host, result, pages) {
  const found = result.counts.map(([k, n]) => chip(`${label('pii_', k)} · ${n}`)).join('');
  host.innerHTML = `<div class="dg-review">
      <section><header><h3>${tr('copy_result')}</h3>
          <div class="dg-pages">${iconBtn('previous', 'previous', 'arrow-left')}<span role="status"></span>${iconBtn('next', 'next', 'arrow-right')}</div></header>
        <pre tabindex="0" class="dg-preview"></pre></section>
      <section>
        ${facts([['records', String(result.records)], ['replacements', String(result.changed)]])}
        ${found ? `<div class="dg-tags">${found}</div>` : ''}
        ${message(t('review_risk'), 'warning')}
        ${area('justification')}<tf-toggle data-approve label="${tr('verified_copy')}"></tf-toggle>
        <div data-errors></div>${btn('create_copy', 'create', 'primary', 'icon="check"')}</section></div>
    ${technical([['task_id', result.taskId], ['version_id', result.versionId], ['output_digest', result.outputDigest]])}`;
  let index = 0;
  const body = host.querySelector('pre');
  const controls = host.querySelector('.dg-pages');
  controls.hidden = pages.length <= 1;
  function show() {
    body.textContent = pages[index];
    body.scrollTop = 0;
    controls.querySelector('span').textContent = `${index + 1} / ${pages.length}`;
    controls.querySelector('[data-action="previous"]').toggleAttribute('disabled', index === 0);
    controls.querySelector('[data-action="next"]').toggleAttribute('disabled', index === pages.length - 1);
  }
  controls.addEventListener('click', (event) => {
    const button = event.target.closest('tf-button');
    if (!button || button.hasAttribute('disabled')) return;
    index += button.dataset.action === 'next' ? 1 : -1;
    show();
  });
  show();
}

/// `picked` is the dataset the reader has already pointed at. Without one the form asks:
/// a dataset chosen for the reader could as well be a copy made here before.
async function start(host, datasets, picked, created) {
  const api = await connectData();
  if (!host.isConnected) return;
  let active;
  const offered = datasets.map((d) => [d.datasetId, `${d.name} · ${d.kind.toUpperCase()}`]);
  if (!picked) offered.unshift(['', t('choose')]);
  host.innerHTML = `<ol class="dg-stages" data-stages></ol>
    <div class="dg-fields">${select('datasetId', offered, picked, 'dataset')}
      <div data-profile></div></div>
    <div data-rule></div><div data-preview></div>`;
  const source = host.querySelector('[data-field="datasetId"]');
  source.setAttribute('wrap-selected', '');
  const [profile, chosen, output] = ['profile', 'rule', 'preview'].map((key) => host.querySelector(`[data-${key}]`));

  /// Every choice gives up the work of the one before, whose answer would otherwise appear
  /// under a dataset or a recipient it was not made for.
  function choice(datasetId) {
    active?.abort();
    active = new AbortController();
    const { signal } = active;
    return { signal, send: (action, data) => api.send(action, { datasetId, ...data }, { signal }) };
  }

  function choose(datasetId, releases) {
    const { signal, send } = choice(datasetId);
    const target = value(profile, 'target');
    const rule = releases.find((r) => r.target === target);
    progress(host, 0);
    output.replaceChildren();
    chosen.innerHTML = facts([['recipient', text(rule.recipient)], ['purpose', text(rule.purpose)], ['risk_assessment', text(rule.riskAssessment)]])
      + `<div data-errors></div>${btn('preview_copy', 'preview', 'primary', 'icon="search"')}`;
    const again = chosen.querySelector('[data-action="preview"]');
    on(chosen, 'preview', async () => {
      again.setAttribute('variant', 'primary');
      output.replaceChildren();
      reveal(working(output, t('preparing')));
      try {
        const result = await send('PrepareTraining', { target, approval: null });
        const pages = [];
        let { ticket } = result;
        while (ticket && output.isConnected) {
          const page = await send('TrainingPage', { target, ticket, policyRevision: result.policyRevision });
          ticket = page.ticket;
          pages.push(page.data);
        }
        if (!output.isConnected) return;
        if (!pages.length || ticket) throw new Error(t('failed'));
        preview(output, result, pages);
        progress(host, 1);
        // The next step is the approval below, not a second preview.
        again.setAttribute('variant', 'secondary');
        host.scrollIntoView({ block: 'start' });
        decide(datasetId, target, result.fingerprint);
      } catch (error) {
        if (!signal.aborted) output.replaceChildren();
        throw error;
      }
    });
  }

  function decide(datasetId, target, fingerprint) {
    const approve = output.querySelector('[data-approve]');
    approve.addEventListener('change', () => progress(host, approve.checked ? 2 : 1));
    for (const field of [approve, output.querySelector('[data-field="justification"]')]) {
      field.addEventListener('change', () => output.querySelector('[data-errors]').replaceChildren());
    }
    on(output, 'create', async () => {
      const justification = value(output, 'justification');
      if (!justification || !approve.checked) throw new Error(t('review_needed'));
      // The decision is made: another choice would only take its result off the screen.
      const fields = [...host.querySelectorAll('[data-field], [data-approve], [data-action="preview"]')];
      const lock = (locked) => fields.forEach((field) => field.toggleAttribute('disabled', locked));
      lock(true);
      const sign = working(output.querySelector('[data-action="create"]').parentElement, t('creating_copy'));
      reveal(sign);
      try {
        await create(datasets.find((d) => d.datasetId === datasetId), { root: host, created },
          () => api.send('PrepareTraining', { datasetId, target, approval: { fingerprint, justification } }));
      } finally {
        sign.remove();
        lock(false);
      }
    });
  }

  /// A page that shortened while it waits would move under the reader.
  function hold(waiting) {
    for (const part of [profile, chosen]) part.style.minHeight = waiting ? `${part.offsetHeight}px` : '';
  }

  /// Puts the answer in place of the loading note. A reader who has scrolled away
  /// from it in the meantime is not brought back, so everything the answer adds is
  /// drawn after looking where the note stands.
  function settle(draw) {
    const { top, bottom } = chosen.getBoundingClientRect();
    hold(false);
    draw();
    if (bottom > 0 && top < window.innerHeight) reveal(chosen);
  }

  async function targets() {
    const datasetId = value(host, 'datasetId');
    const { signal, send } = choice(datasetId);
    hold(Boolean(datasetId));
    progress(host, 0);
    profile.replaceChildren();
    output.replaceChildren();
    chosen.innerHTML = datasetId ? message(I18n.t('common.loading')) : '';
    if (!datasetId) return;
    reveal(chosen);
    let releases;
    try {
      ({ releases } = await send('TrainingTargets'));
    } catch (error) {
      if (signal.aborted) return;
      const stopped = protectionStop(String(error?.message ?? error));
      settle(() => { chosen.innerHTML = message(stopped || t('training_access'), 'warning'); });
      if (stopped) return;
      throw error;
    }
    if (!host.isConnected) return;
    if (!releases.length) {
      settle(() => {
        chosen.innerHTML = banner(t('no_training_profiles'), api.can('policy.manage') ? btn('open_policy', 'policy', 'secondary', 'icon="settings"') : '');
      });
      on(chosen, 'policy', () => Router.navigate('data-protection', { tab: 'policy', orgId: api.orgId }));
      return;
    }
    // The profile of another dataset is the one this dataset, a copy of it, was approved under.
    const [{ scope, recipient, purpose }] = releases;
    if (scope !== datasetId) {
      const original = named(datasets.find((d) => d.datasetId === scope)?.name, 'catalog');
      settle(() => {
        chosen.innerHTML = `${banner(t('already_copy'), '', 'info')}<p class="dg-hint">${e(t('copy_origin', { source: original, recipient, purpose }))}</p>`;
      });
      return;
    }
    settle(() => {
      profile.innerHTML = select('target', releases.map((r) => [r.target, `${r.recipient} · ${label('training_', r.target)}`]), releases[0].target, 'profile');
      profile.querySelector('[data-field="target"]').addEventListener('change', () => {
        choose(datasetId, releases);
        reveal(chosen);
      });
      choose(datasetId, releases);
    });
  }
  source.addEventListener('change', () => {
    targets().catch((error) => toast(problem(error), 'error'));
  });
  progress(host, 0);
  reveal(host);
  // The button that opened the form goes away; a reader who has left it keeps their place.
  if (host.closest('.dg-training').contains(document.activeElement)) source.focus();
  if (picked) await targets();
}

/// `created` receives the new dataset, so the screen can open it.
export function trainingCopy(container, all, created) {
  const datasets = all.filter((d) => d.datasetId && formats.includes(d.kind));
  if (!datasets.length) return;
  const root = document.createElement('div');
  root.className = 'dg-view dg-training';
  root.innerHTML = card('training_copy', `<p class="dg-hint">${e(t('copy_hint'))}</p><div data-errors></div><div data-training></div>`,
    btn('prepare_copy', 'open', 'secondary', 'icon="shield"'));
  // Where the screen has a list of datasets it stands beside this card, and its row
  // clicked last is the dataset the reader is looking at.
  let clicked;
  for (const beside of container.children) {
    beside.addEventListener('row-click', ({ detail }) => { clicked = detail?.row?._datasetId; });
  }
  container.append(root);
  const form = root.querySelector('[data-training]');
  const opener = root.querySelector('[data-action="open"]');
  const errors = root.querySelector('[data-errors]');
  const creation = datasets.map((d) => creations.get(d.datasetId)).find(Boolean);
  const copy = made && all.find((d) => d.datasetId === made.id);
  if (creation) {
    opener.hidden = true;
    const sign = working(form, t('creating_copy'), creation.since);
    creation.shown = {
      root,
      created,
      failed(error) {
        sign.remove();
        opener.hidden = false;
        errors.innerHTML = message(problem(error), 'danger');
      },
    };
  } else if (copy) {
    const said = t(made.existing ? 'copy_known_named' : 'copy_saved_named', { name: copy.name });
    form.innerHTML = banner(made.chosen ? `${said} ${t('copy_chosen')}` : said, '', 'info');
    made = undefined;
    // A screen that starts trainings says at its button whether this copy may be used.
    if (!container.querySelector('[data-copy-state]')) {
      const state = document.createElement('div');
      form.append(state);
      followCopy(state)(copy);
    }
  }
  on(root, 'open', async () => {
    const picked = datasets.length === 1 ? datasets[0] : datasets.find((d) => d.datasetId === clicked);
    await start(form, datasets, picked?.datasetId ?? '', created);
    opener.hidden = true;
  });
}
