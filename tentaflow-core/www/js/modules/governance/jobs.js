// ============ File: jobs.js - Show immutable model attempts and revise their task's privacy declaration. ============

import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { escapeHtml as e } from '/js/utils.js';
import { mergeValue } from '/js/modules/s3/merge.js';
import { activityOptions, effort, missingFields, missingText, workers } from './list.js';
import { placeNotes } from './place.js';
import {
  account, actor, amount, area, assetName, assetVersion, banner, bindMore, btn, card, changes, conflicted, facts, fieldName, footer, glyph, history,
  iconBtn, input, label, lasted, lookup, message, messages, modelName, modelVersion, moment, named, on, operation, origin, performer, personal, ref,
  refused, select, status, suggestions, t, technical, technicalSets, text, throughKey, tiles, title, tr, value, when,
} from './widgets.js';

const editable = (view, row) => row.writableHere && view.can('jobs.write') && row.status !== 'running';

function reference(view, { privacy }, activities) {
  if (privacy.externalRef) return `${e(privacy.externalRef)}<div class="dg-secondary">${tr('external_register')}</div>`;
  if (!privacy.activityId) return '';
  return view.can('activities.read') ? ref('activity', privacy.activityId, activities.get(privacy.activityId))
    : `<span class="dg-none">${tr('activity_hidden')}</span>`;
}

/// Policies are numbered from 1; a zero says that approved rules disagreed and none was applied.
function purposeSource(revision) {
  if (revision == null) return '';
  return `<div class="dg-secondary">${tr(revision ? 'purpose_from_rule' : 'purpose_rules_differ')}</div>`;
}

/// What marked the task. Core tells of an assessment made after the calls in a change without a number.
function markSource(row, changes) {
  const raised = changes.find(({ revision }) => revision === 0);
  return [label('source_', row.personalSource), raised && t('source_raised', { when: when(raised.changedAt) })].filter(Boolean)
    .map((line) => `<div class="dg-secondary">${e(line)}</div>`).join('');
}

function declaration(view, row, activities, changes) {
  const { privacy } = row;
  const note = row.status === 'running' ? message(t('in_progress'))
    : !row.writableHere && view.can('jobs.write') ? message(t('wrong_node'), 'warning') : '';
  return card('privacy', facts([
    ['personal', personal(privacy.personal) + markSource(row, changes)],
    ['purpose', text(privacy.purpose) + purposeSource(row.purposeRevision)],
    ['reference', reference(view, row, activities)],
  ]) + note, editable(view, row) ? btn('change', 'edit', 'secondary', 'icon="edit"') : '');
}

/// The part of an asset a call read: a sentence for the reader, digests for the evidence.
function selection(raw) {
  if (!raw) return { text: '', ids: [] };
  if (/^page:\d+$/.test(raw)) return { text: t('selected_page', { n: raw.slice(5) }), ids: [] };
  if (!raw.startsWith('{')) return { text: raw, ids: [] };
  try {
    const part = JSON.parse(raw);
    if (part.kind === 'frame' && Number.isSafeInteger(part.captured_ms) && Number.isSafeInteger(part.width) && Number.isSafeInteger(part.height)) {
      return {
        text: `${t('selected_frame', { size: `${part.width} × ${part.height}` })}, ${when(new Date(part.captured_ms).toISOString())}`,
        ids: [['frame_pts', part.pts_ns == null ? '' : String(part.pts_ns)], ['selected_digest', part.sha256]],
      };
    }
    if (part.kind === 'training_row' && Number.isSafeInteger(part.row) && part.row > 0) {
      return { text: t('selected_row', { n: part.row }), ids: [['selected_digest', part.sha256]] };
    }
    if (part.kind === 'page' && Number.isSafeInteger(part.page) && part.page > 0) {
      return { text: t('selected_page', { n: part.page }), ids: [['selected_digest', part.sha256]] };
    }
    // Core tells no more of them to a reader the catalogue is closed to.
    if (part.kind === 'bus_records' && !part.ranges) return { text: t('selected_messages_closed'), ids: [] };
    if (part.kind === 'bus_records' && Array.isArray(part.ranges) && part.ranges.length
      && part.ranges.every((range) => Array.isArray(range) && range.length === 4 && range.every(Number.isSafeInteger))) {
      return {
        text: `${messages(part.ranges, part.partitions)} · ${t('selected_group', { name: part.group })}`,
        ids: [['selected_digest', part.sha256]],
      };
    }
    if (['file_part', 'file_changed'].includes(part.kind) && Number.isSafeInteger(part.characters) && part.characters >= 0) {
      return {
        text: `${t('selected_' + part.kind)}, ${t('characters', { count: part.characters })}`,
        ids: [['selected_digest', part.sha256 ?? '']],
      };
    }
    const full = ['summary', 'summary_input'].includes(part.kind);
    if ((full || (part.kind === 'passage' && Number.isInteger(part.chunk) && part.chunk >= 0))
      && Number.isInteger(part.characters) && part.characters >= 0 && /^[a-f0-9]{64}$/.test(part.sha256)) {
      const name = full ? t('selected_' + part.kind) : t('selected_passage', { n: part.chunk + 1 });
      return { text: `${name}, ${t('characters', { count: part.characters })}`, ids: [['selected_digest', part.sha256]] };
    }
  } catch { /* A form this version does not know is shown as evidence below. */ }
  return { text: t('selection_unknown'), ids: [['selection', raw]] };
}

/// `unsaid` stands where a call named no part of its input. That says something about an asset the
/// reader can see; about a hidden one it would only be a riddle, and of data recorded with its
/// extent a call that names no part was given all. So was one with a file from a chat: Core names
/// every part or changed wording of such a file (`Block::selection`).
function inputName(view, item, labels) {
  const found = labels.get(item.assetId + item.versionId);
  const open = view.can('catalog.read');
  const name = named(open && found && assetName(found.name, found.kind), 'catalog');
  const attached = found?.kind === 'chat_file';
  return {
    name, link: open ? ref('catalog', item.assetId, name, item.versionId) : `<span class="dg-none">${e(name)}</span>`,
    unsaid: attached ? t('whole_file') : found && !found.extent ? t('whole_input') : '',
    // The name of a file from a chat begins with its kind.
    kind: found && !attached ? label('kind_', found.kind) : '',
    about: found ? [assetVersion(found.versionNumber), amount(found.kind, found.extent)] : [],
  };
}

/// An input with what it is, where it is kept once that is read, and what was taken from it.
function inputLine({ assetId }, link, kind, about) {
  const rest = (kind && about ? ' · ' : '') + about;
  return `<li>${glyph('file-text')}<div>${link}<div class="dg-secondary">${e(kind)}<span data-place="${e(assetId)}"></span>${e(rest)}</div></div></li>`;
}

/// Every asset once, with the parts all the calls together read from it.
function inputsCard(view, attempts, labels) {
  const used = new Map();
  for (const item of attempts.flatMap((attempt) => attempt.inputs)) {
    const key = item.assetId + item.versionId;
    if (!used.has(key)) used.set(key, { item, parts: new Set() });
    used.get(key).parts.add(selection(item.selection).text);
  }
  if (!used.size) return message(t('no_inputs'));
  return `<ul class="dg-linked">${[...used.values()].map(({ item, parts }) => {
    const { link, unsaid, kind, about } = inputName(view, item, labels);
    const shown = [...parts].map((text) => text || unsaid).filter(Boolean).slice(0, 3).join('; ') + (parts.size > 3 ? ` ${t('more_parts', { count: parts.size - 3 })}` : '');
    return inputLine(item, link, kind, [...about, shown].filter(Boolean).join(' · '));
  }).join('')}</ul>`;
}

function modelsCard(row, versions) {
  if (!row.models.length) return message(t('no_attempts'));
  return `<ul class="dg-linked">${row.models.map(([id, version, role]) => {
    return `<li>${glyph(role === 'privacy' ? 'shield' : 'brain')}<div><strong>${e(modelName(id, row.operation))}</strong>
      <div class="dg-secondary">${e([label('role_', role), modelVersion(id, version, versions, true)].join(' · '))}</div></div></li>`;
  }).join('')}</ul>`;
}

/// The one who made a call, where that is not whom the task ran for. The checks Core
/// adds to every task would only repeat themselves here.
function other(row, { modelRole, performer: by }) {
  if (!by || modelRole === 'privacy' || (by.kind === row.actorKind && by.id === row.actorId)) return '';
  const name = performer(by, row.origin);
  return name === account(row) ? '' : name;
}

/// A training on recordings has thousands of inputs. A call shows the first of them and folds
/// their identifiers; the card of the task lists and links every one.
const LISTED = 40;

function call(view, row, attempt, index, versions, labels) {
  const by = other(row, attempt);
  const version = modelVersion(attempt.modelId, attempt.modelVersion, versions, true);
  const left = attempt.inputs.length - LISTED;
  const inputs = attempt.inputs.slice(0, LISTED).map((item) => {
    const { name, link, unsaid, kind, about } = inputName(view, item, labels);
    const part = selection(item.selection);
    const read = [...about, part.text || unsaid].filter(Boolean).join(' · ');
    return {
      line: inputLine(item, link, kind, read),
      evidence: [[name, kind, read].filter(Boolean).join(' · '),
        [['asset_id', item.assetId], ['version_id', item.versionId], ...part.ids, ['assessment_id', item.assessmentId]], item.assetId],
    };
  });
  return `<li class="dg-call" data-attempt="${e(attempt.attemptId)}">
    <div class="dg-call-row">${glyph(attempt.modelRole === 'privacy' ? 'shield' : 'brain')}
      <div class="dg-call-name"><strong>${e(operation(attempt.kind))}</strong>
        <div class="dg-secondary">${e(`${modelName(attempt.modelId, attempt.kind)} · ${version}`)}</div>
        ${by && `<div class="dg-secondary">${e(t('performed_by', { count: 1, names: by }))}</div>`}</div>
      <div class="dg-tags">${index > 1 ? `<span class="dg-secondary">${tr('retry_of')} ${index - 1}</span>` : ''}${status(attempt.status)}</div>
      <div class="dg-call-time"><time datetime="${e(attempt.startedAt)}">${e(new Date(attempt.startedAt).toLocaleTimeString(I18n.getLanguage()))}</time>
        <div class="dg-secondary">${e(lasted(attempt.startedAt, attempt.finishedAt))}</div></div>
      ${iconBtn('call_details', 'open-call', 'chevron-down')}</div>
    <div class="dg-call-more" hidden>
      ${facts([['performer', attempt.performer ? e(performer(attempt.performer, row.origin)) : `<span class="dg-none">${tr('performer_unrecorded')}</span>`], ['model_role', e(label('role_', attempt.modelRole))], ['model_version', e(version)], ['version_source', e(label('proof_', attempt.versionSource))],
        ['started_at', e(when(attempt.startedAt))], ['finished_at', e(when(attempt.finishedAt))]])}
      ${inputs.length ? `<h3>${tr('inputs')}</h3><ul class="dg-linked">${inputs.map(({ line }) => line).join('')}${
        left > 0 ? `<li class="dg-secondary">${e(t('more_assets', { count: left }))}</li>` : ''}</ul>${
        technicalSets(inputs.map(({ evidence }) => evidence), 'technical_inputs')}` : ''}
      ${technical([
        ['model_id', attempt.modelId], ['model_version', attempt.modelVersion], ['operation_id', attempt.operationId],
        ['attempt_id', attempt.attemptId], ['parent_operation_id', attempt.parentOperationId], ['performer_id', attempt.performer?.id], ['step_id', attempt.stepId], ['node_id', attempt.nodeId]], 'technical_call')}</div></li>`;
}

/// What the form holds of a declaration.
const declared = ({ personal, purpose, activityId, externalRef }) => ({
  personal, purpose,
  reference: { kind: activityId ? 'internal' : externalRef ? 'external' : '', activityId: activityId ?? null, externalRef: externalRef ?? '' },
});
const sameReference = (a, b) => ['kind', 'activityId', 'externalRef'].every((key) => a[key] === b[key]);

/// What changed in a task while its form was open, and the choice of a mark that has to be made again.
function comparison({ before, source, choice }, now, names) {
  const rows = ['personal', 'purpose', 'activityId', 'externalRef'].filter((key) => (before[key] ?? '') !== (now[key] ?? ''))
    .map((key) => ({ field: fieldName(key), before: before[key] ?? '', after: now[key] ?? '' }));
  return `<div data-met tabindex="-1" role="region" aria-label="${tr('met')}">${card('met', `<p class="dg-hint">${tr('met_hint')}</p>
    ${rows.length ? `<h3>${tr('met_since')}</h3><div class="dg-history">${changes(rows, { names })}</div>${source}` : ''}
    ${choice ? message(t('met_mark', { mark: t('personal_' + choice) }), 'warning') : ''}`)}</div>`;
}

/// `met` is what the form held when its task turned out to have changed, laid on `row`, the task as
/// it is now.
function edit(view, row, activities, met = null) {
  if (!editable(view, row)) throw new Error(t('denied'));
  const { host, send } = view;
  const p = row.privacy;
  const start = met?.values ?? declared(p);
  let activity = start.reference.activityId;
  const internal = view.can('activities.read');
  const choices = p.personal === 'yes' && !view.can('jobs.correct') ? ['yes'] : ['yes', 'no', 'unknown'];
  const references = [['', t('no_reference')], ['external', t('external_ref')]];
  if (internal || start.reference.kind === 'internal') references.push(['internal', t('activity_id')]);
  host.innerHTML = title('edit', t('update_privacy'), {
    sub: `${operation(row.operation)} · ${account(row)} · ${moment(row.startedAt)}`, state: status(row.status),
  })
    + `<div data-editing>${met ? comparison(met, p, activities) : ''}${card('privacy', `<div class="dg-fields">
        ${select('personal', choices.map((v) => [v, t('personal_' + v)]), start.personal)}
        ${select('reference', references, start.reference.kind)}
        <div data-external>${input('externalRef', start.reference.externalRef, 'maxlength="384"')}</div>
        <div data-internal>${internal ? `${lookup('activityId')}<p class="dg-hint">${tr('activity_choice')}</p>` : message(t('activity_hidden'))}</div>
        <div class="dg-wide">${area('purpose', start.purpose, 4096)}</div>
        <div class="dg-wide">${area('reason', met?.reason)}</div></div>${message(t('privacy_explain'))}`)}
      ${footer()}</div>`;
  function paint() {
    const kind = value(host, 'reference');
    host.querySelector('[data-external]').hidden = kind !== 'external';
    host.querySelector('[data-internal]').hidden = kind !== 'internal';
  }
  paint();
  host.querySelector('[data-field="reference"]').addEventListener('change', paint);
  if (internal) {
    const combo = host.querySelector('[data-field="activityId"]');
    combo.value = start.reference.name ?? (activity ? named(activities.get(activity), 'activity') : '');
    combo.addEventListener('input', () => { activity = null; });
    suggestions(host, 'activityId', (query) => activityOptions(view, query, p.activityId), (id) => { activity = id; });
  }
  function typed() {
    const kind = value(host, 'reference');
    return {
      personal: value(host, 'personal'), purpose: value(host, 'purpose'),
      reference: {
        kind, activityId: kind === 'internal' ? activity : null, externalRef: kind === 'external' ? value(host, 'externalRef') : '',
        name: kind === 'internal' && internal ? value(host, 'activityId') : undefined,
      },
    };
  }

  /// Reads the task as it is now and opens the form again over it, with everything typed so far.
  /// Saving stays a separate step and names the state shown here. A mark chosen over another one is
  /// not carried over: it is chosen again, or the newer mark stays.
  async function compare() {
    let now;
    try {
      now = await send('GetTask', { taskId: row.taskId, offset: 0 });
    } catch (error) {
      if (error?.name === 'AbortError' || refused(error)) throw error;
      throw new Error(t('met_unread'));
    }
    if (now.row.status === 'running') throw new Error(t('in_progress'));
    const [saved, mine, current] = [declared(p), typed(), declared(now.row.privacy)];
    const mark = mergeValue(saved.personal, mine.personal, current.personal);
    const purpose = mergeValue(saved.purpose, mine.purpose, current.purpose);
    const reference = mergeValue(saved.reference, mine.reference, current.reference, sameReference);
    edit(view, now.row, new Map([...activities, ...now.activities]), {
      before: p, source: current.personal === saved.personal ? '' : markSource(now.row, now.history),
      choice: mark.from === 'clash' && (current.personal !== 'yes' || view.can('jobs.correct')) ? mine.personal : '',
      reason: value(host, 'reason'),
      values: { personal: mark.value ?? current.personal, purpose: purpose.value ?? mine.purpose, reference: reference.value ?? mine.reference },
    });
    const shown = host.querySelector('[data-met]');
    shown.focus({ preventScroll: true });
    shown.scrollIntoView({ block: 'start' });
  }

  on(host, 'cancel', () => view.back());
  on(host, 'save', async () => {
    const { personal, purpose, reference: { kind, activityId, externalRef } } = typed();
    const reason = value(host, 'reason');
    if (personal !== p.personal && !reason) throw new Error(t('need_reason'));
    if (kind && !activityId && !externalRef) throw new Error(t('choose_reference'));
    let result;
    try {
      result = await send('UpdateTask', {
        taskId: row.taskId, revision: row.revision, shown: p, reason, privacy: { personal, purpose, activityId, externalRef: externalRef || null },
      });
    } catch (error) {
      if (!conflicted(error)) throw error;
      return compare();
    }
    await view.saved(result.id);
  });
}

/// What the declaration still lacks. Only who can add it is asked to.
function gapNotice(view, row) {
  const fields = missingFields(row.privacy);
  if (!fields.length) return '';
  const missing = missingText(fields);
  if (editable(view, row)) return banner(t('gap', { missing }), btn('complete', 'complete', 'primary'));
  return banner([t('gap_known', { missing }), !view.can('jobs.write') && t('gap_reader')].filter(Boolean).join(' '), '', 'info');
}

export async function showJob(view) {
  const { host, state, send } = view;
  const get = (offset) => send('GetTask', { taskId: state.id, offset });
  const result = await get(0);
  const { row, versions, runOpens } = result;
  const activities = new Map(result.activities);
  view.entitle(operation(row.operation));
  if (state.mode === 'edit') return edit(view, row, activities);
  const { main: [[model, version] = [], ...others], checking } = workers(row);
  const [made, ...rest] = effort(row);
  // The run that leads the models of a training holds its input, but it is no call.
  const isRun = ({ modelRole }) => modelRole === 'run';
  const lead = result.attempts.find(isRun);
  host.innerHTML = title('brain', operation(row.operation), {
    sub: [origin(row.origin), row.repeat && t('repeat')].filter(Boolean).join(' · '), state: status(row.status),
    actions: (runOpens ? btn('open_events', 'events', 'secondary', 'icon="activity"') : '') + iconBtn('refresh', 'refresh', 'refresh'),
  })
    + gapNotice(view, row)
    + tiles([
      ['actor_id', actor(row), e(throughKey(row)), '<span data-performers></span>', row.parentTaskId && ref('jobs', row.parentTaskId, t('parent_task_id'))],
      ['time', e(when(row.startedAt)), e(row.finishedAt ? t('took', { time: lasted(row.startedAt, row.finishedAt) }) : t(row.status === 'running' ? 'still_running' : 'end_unknown'))],
      ['model_id', model && e(modelName(model, row.operation)), model && e(modelVersion(model, version, versions, true)), others.length && e(t('more_models', { count: others.length })),
        checking.length && e(t('check_models', { count: checking.length }))],
      ['execution', e(made ?? t('no_attempts')), ...rest.map(e)],
    ])
    + `<div class="dg-columns"><div>${card('inputs', '<div data-inputs></div>') + card('models_used', '<div data-models></div>')}</div>
      <div>${declaration(view, row, activities, result.history)}</div></div>`
    + card('attempts', '<ol class="dg-calls" data-attempts></ol>' + btn('more', 'more'))
    + card('history', `<div data-history>${history(result.history, { names: activities })}</div>`)
    + technical([
      ['task_id', row.taskId], ['run_id', row.runId], ['conversation_id', row.conversationId], ['question_id', row.questionId],
      ['parent_task_id', row.parentTaskId], ['actor_id', row.actorId], ['node_id', row.nodeId],
      ...(lead ? [[`proof_${lead.versionSource}`, lead.modelVersion]] : []),
    ], 'technical_task');
  const list = host.querySelector('[data-attempts]');
  const labels = new Map();
  let notes = new Map();
  const readNotes = placeNotes(view, (known) => {
    notes = known;
    paintNotes();
  });
  /// Asks where every input shown so far is kept, all of them at once.
  view.reread = () => readNotes([...new Map([...labels.values()].map(({ assetId, name, kind }) => (
    [assetId, { value: assetId, label: assetName(name, kind) }]))).values()]);
  function paintNotes() {
    for (const line of host.querySelectorAll('[data-place]')) {
      const note = notes.get(line.dataset.place);
      // Where nothing stands before the note, it leads the line.
      line.textContent = !note ? '' : line.previousSibling ? ` · ${note}` : `${note} · `;
    }
  }
  const attempts = [];
  const tries = new Map();
  function add(page) {
    for (const found of page.inputs) labels.set(found.assetId + found.versionId, found);
    attempts.push(...page.attempts);
    list.insertAdjacentHTML('beforeend', page.attempts.filter((attempt) => !isRun(attempt)).map((attempt) => {
      const index = 1 + (tries.get(attempt.operationId) || 0);
      tries.set(attempt.operationId, index);
      return call(view, row, attempt, index, versions, labels);
    }).join('') || (list.childElementCount ? '' : `<li>${message(t('no_attempts'))}</li>`));
    const names = [...new Set(attempts.map((attempt) => other(row, attempt)).filter(Boolean))];
    const performers = host.querySelector('[data-performers]');
    performers.textContent = names.length ? t('performed_by', { count: names.length, names: names.join(', ') }) : '';
    performers.parentElement.hidden = !names.length;
    host.querySelector('[data-inputs]').innerHTML = inputsCard(view, attempts, labels);
    host.querySelector('[data-models]').innerHTML = modelsCard(row, versions);
    paintNotes();
  }
  function toggle(item, open) {
    item.querySelector('.dg-call-more').hidden = !open;
    item.querySelector('[data-action="open-call"]').setAttribute('aria-expanded', String(open));
  }
  add(result);
  list.addEventListener('click', (event) => {
    const line = event.target.closest('.dg-call-row');
    if (!line || event.target.closest('a')) return;
    const item = line.parentElement;
    toggle(item, item.querySelector('.dg-call-more').hidden);
  });
  const change = () => view.go(state.tab, row.taskId, { mode: 'edit' });
  on(host, 'edit', change);
  on(host, 'complete', change);
  on(host, 'events', () => Router.navigate('events', { run: row.runId }));
  on(host, 'refresh', () => view.go(state.tab, row.taskId, { replace: true }));
  // A link from Events names one call; it is opened wherever in the list it is.
  const wanted = () => state.attempt && list.querySelector(`[data-attempt="${CSS.escape(state.attempt)}"]`);
  let seeking = !!state.attempt;
  const more = bindMore(host, 40, result.total, async (offset) => {
    const page = await get(offset);
    if (row.attempts !== page.row.attempts || row.revision !== page.row.revision) throw new Error(t('conflict'));
    add(page);
    if (!seeking) view.reread();
    if (page.history.length) host.querySelector('[data-history]').insertAdjacentHTML('beforeend', history(page.history, { names: new Map(page.activities) }));
  });
  while (seeking) seeking = !wanted() && await more();
  view.reread();
  const item = wanted();
  if (!item) return;
  toggle(item, true);
  item.classList.add('dg-selected');
  state.scroll = null;
  // From its first line: a call with many inputs is taller than the window.
  item.scrollIntoView({ block: 'start' });
}
