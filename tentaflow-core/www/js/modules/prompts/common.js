// ===== File: modules/prompts/common.js - what every part of the "Prompty" screen says the same way =====

import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';

export const T = (key, params) => I18n.t(`prompts.${key}`, params);

export const icon = (id) => `<svg class="icon"><use href="#i-${id}"/></svg>`;

/** Stands for the text being typed wherever a version is chosen. */
export const DRAFT = 'draft';

export function when(epoch) {
  return new Intl.DateTimeFormat(I18n.getLanguage(), { dateStyle: 'medium', timeStyle: 'short' })
    .format(new Date(Number(epoch) * 1000));
}

/** Who wrote a version. A removed account keeps its number, and only that. */
export function who(author) {
  if (!author) return 'TentaFlow';
  return author.name ?? T('author_gone', { id: author.id });
}

/** "23 gru 2026, 10:00, Anna", and the server when it was not this one. */
export function written(version) {
  return [when(version.createdAtEpoch), who(version.author), version.server && T('on_server', { server: version.server })]
    .filter(Boolean).join(', ');
}

/** A prompt TentaFlow ships comes in several languages under one name. */
export function promptName({ name, language }) {
  if (!language) return name;
  return `${name} (${new Intl.DisplayNames([I18n.getLanguage()], { type: 'language' }).of(language)})`;
}

export const versionName = (version) => T('version_n', { version: version.version });

/** The versions as options of a picker; `draft` adds the text being typed. */
export function versionOptions(versions, draft) {
  return [
    ...(draft ? [{ value: DRAFT, label: T('draft_version') }] : []),
    ...versions.map((version) => ({ value: version.id, label: `${versionName(version)} · ${written(version)}` })),
  ];
}

export function optionsHtml(options, selected) {
  return options.map(({ value, label }) => `<option value="${escapeAttr(value)}"${value === selected ? ' selected' : ''}>${escapeHtml(label)}</option>`).join('');
}

/** Whether a new version changes what this place does at once. */
export const followsNewest = ({ place, version }) => version == null && (place.Flow?.active ?? true);

function placeName(place) {
  if (place.ProcessOf) return T('place_process_of', { owner: who(place.ProcessOf.owner) });
  return (place.Flow ?? place.Process)?.name ?? T('place_meeting_notes');
}

/** The places that use a prompt. A flow opens from here; what follows the newest version says so. */
export function placesHtml(uses) {
  return `<ul class="prm-places">${uses.map(({ place, version }) => {
    const graph = place.Flow ?? place.Process;
    const address = graph && `#/flow-builder?flowId=${encodeURIComponent(graph.id)}${place.Process ? '&mode=bpmn' : ''}`;
    const name = escapeHtml(placeName(place));
    const how = [
      place.Process && T('place_process'),
      graph?.block && T('place_block', { block: graph.block }),
      version == null ? T('newest') : version === 0 ? T('place_unknown_version') : T('version_n', { version }),
      place.Flow && !place.Flow.active && T('place_inactive'),
    ].filter(Boolean).join(' · ');
    return `<li>${graph ? `<a href="${escapeAttr(address)}">${name}</a>` : `<b>${name}</b>`}<span>${escapeHtml(how)}</span></li>`;
  }).join('')}</ul>`;
}

/** The names of these places in one line, each once. */
export const placeNames = (uses) => [...new Set(uses.map(({ place }) => placeName(place)))]
  .map((name) => T('quoted', { name })).join(', ');

/** What went wrong, for the person at the screen. */
export function problem(err) {
  if (err.code === 'NotFound') return T('gone');
  if (err.code === 'PolicyDenied') return T('denied');
  return T('error', { message: err.message });
}

export const showProblem = (err) => toast(problem(err), 'error', 8000);
