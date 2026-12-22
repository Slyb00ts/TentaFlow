// ============ File: project-studio-files.js - Say why a project file was not indexed or cannot be previewed. ============

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { protectionStop, withoutIds } from '/js/lib/protection-stop.js';
import '/js/components/tf-disclosure.js';

const t = (key, vars) => I18n.t(`project_files.${key}`, vars);

const NO_SPACE = /insufficient disk space|no space left on device|database or disk is full/i;

// What a recorded error proves, the sentence for it and what the reader can do about it.
// The blocks of the ingest flow stand last: a block that failed says where the file
// stopped, never why.
const CAUSES = [
  [/no text content|no extractable text|pusty tekst wejściowy|nie wyprodukował żadnego chunka|markdown jest pusty|nie zawiera treści|nie zwróciła tekstu/i, 'problem_no_text'],
  [/interrupted by restart/i, 'problem_interrupted', 'hint_again'],
  [/source version changed/i, 'problem_changed', 'hint_again'],
  [/source (?:evidence|assessment) unavailable|unbound source|unable to bind/i, 'problem_catalog', 'hint_retry'],
  [/access (?:revoked|expired)/i, 'problem_access', 'hint_again'],
  [NO_SPACE, 'problem_space', 'hint_space'],
  [/backend\.(?:unavailable|busy)|runtime executor not available|has no live service instance|not found in catalog/i, 'problem_model_unavailable', 'hint_retry'],
  [/model\.timeout/i, 'problem_model_timeout', 'hint_retry'],
  [/did not read the whole page/i, 'problem_page', 'hint_retry'],
  [/^blob\b/i, 'problem_content', 'hint_file'],
  [/^url fetch/i, 'problem_address', 'hint_address'],
  [/^(?:vision_parse|ocr_pages|page_detect)/, 'problem_read', 'hint_retry'],
  [/^(?:document_router|pdf_rasterize|(?:excel|word|pptx|text)_extract)\b/, 'problem_open', 'hint_file'],
  [/^(?:chunk|embed_chunks|store|embeddings|vector)\b/, 'problem_index', 'hint_retry'],
];

// The only parts of an error that are safe to show: the rest may quote the document,
// an address or the name of a machine.
const FLOW_STEP = /^(?:document_(?:router|parse|merge)|vision_parse(?:_pages)?|ocr_pages|page_detect(?:_pages)?|pdf_rasterize|(?:excel|word|pptx|text)_extract|combine|chunk|embed_chunks|store|flow_result|tentagraf_(?:openie|build))(?=:)/;
const NATIVE_STEP = /^(?:blob read|url fetch|embeddings|vector (?:namespace open|namespace create|batch upsert|cleanup)|ingest queue unavailable|ingest worker panicked)\b/;
const CODE = /\b(?:backend\.(?:unavailable|busy)|model\.(?:timeout|request_failed))\b/;

/// What a recorded error of one file says to its reader: `cause`, `hint` (what to do
/// next) and `technical` (the step and code, for the person who fixes it). Null without
/// an error. `canChange`: whether the reader may index the source again.
export function fileProblem(raw, canChange = true) {
  const text = String(raw ?? '').trim().replace(/^(?:(?:internal error|ingest flow failed):\s*)+/i, '');
  if (!text) return null;
  const flowStep = FLOW_STEP.exec(text)?.[0] ?? '';
  const technical = { step: flowStep || (NATIVE_STEP.exec(text)?.[0] ?? ''), code: CODE.exec(text)?.[0] ?? '', inEvents: !!flowStep };
  const stopped = protectionStop(text);
  if (stopped) return { cause: stopped, hint: '', technical };
  const [, cause, hint] = CAUSES.find(([pattern]) => pattern.test(text)) ?? [null, 'problem_unknown', 'hint_retry'];
  return { cause: t(cause), hint: hint ? t(canChange ? hint : 'hint_ask') : '', technical };
}

// Every file the last job read has its text and only the graph of some is missing. The server
// keeps the counts of that job alone, so they speak for the whole source only when it read
// exactly the files the source has now; otherwise another file may have failed before.
function graphProblem([count, total], fileCount, canBuildGraph) {
  const retry = canBuildGraph
    ? t('hint_graph', { view: I18n.t('project_studio.kb_view_graph'), action: I18n.t('project_studio.tentagraf_build_failed') })
    : t('hint_graph_ask');
  if (total !== fileCount) {
    return { text: t('problem_graph_part', { count }), hint: `${t('hint_graph_part')} ${retry}`, showFiles: true, showGraph: canBuildGraph };
  }
  const missing = t(total === 1 ? 'problem_graph' : 'problem_graphs', { count, total });
  return { graphOnly: true, text: `${t('text_usable')} ${missing}`, hint: retry, showGraph: canBuildGraph };
}

/// What stopped the last indexing of a source, from the counts the server keeps for it.
/// `fileError` is the error of its only file, once it is known; `needsFile` asks for it.
/// `showFiles`: the causes stand beside the files. `graphOnly`: the text of the whole source
/// is indexed; `showGraph`: its reader may build the graph again.
export function sourceProblem(raw, { canChange = true, canBuildGraph = false, fileCount = 0, fileError = '' } = {}) {
  const text = String(raw ?? '').trim();
  if (!text) return null;
  const numbers = (pattern) => pattern.exec(text)?.slice(1).map(Number);
  const failed = numbers(/(\d+) of (\d+) file\(s\) failed/);
  const graphs = numbers(/TentaGraf failed for (\d+) of (\d+) file\(s\)/);
  if (!failed) {
    // Nothing but the graph is proved only by a text that names nothing else.
    if (graphs && /^TentaGraf failed for \d+ of \d+ file\(s\)$/.test(text)) return graphProblem(graphs, fileCount, canBuildGraph);
    const problem = fileProblem(text, canChange);
    return { ...problem, text: `${t('problem_source')} ${problem.cause}` };
  }
  const [count, total] = failed;
  const key = total === 1 ? (fileCount === 1 ? 'problem_file' : 'problem_file_one') : count === total ? 'problem_files_all' : 'problem_files';
  const said = t(key, { count, total });
  if (total > 1 || fileCount !== 1) {
    const noGraph = graphs ? ` ${t('problem_graphs', { count: graphs[0], total: graphs[1] })}` : '';
    return { text: said + noGraph, hint: t('hint_files'), showFiles: true };
  }
  const problem = fileProblem(fileError, canChange);
  return problem
    ? { ...problem, text: `${said} ${problem.cause}` }
    : { text: said, hint: t(canChange ? 'hint_retry' : 'hint_ask'), needsFile: true };
}

/// The step and code of a problem, folded; '' when nothing but the sentence is known.
export function technicalHtml({ step, code, inEvents } = {}) {
  const facts = [['technical_step', step], ['technical_code', code]].filter(([, value]) => value);
  if (!facts.length) return '';
  return `<tf-disclosure label="${escapeAttr(I18n.t('governance.technical'))}">
    <dl class="ps-files-facts">${facts.map(([key, value]) => `<div><dt>${escapeHtml(t(key))}</dt><dd>${escapeHtml(value)}</dd></div>`).join('')}</dl>
    ${inEvents ? escapeHtml(t('technical_events')) : ''}</tf-disclosure>`;
}

/// Why a source could not be added. It is created only after all its files are on the
/// server, so without space the same button (`action`) tries again and adds it once.
export function addSourceProblem(error, action) {
  const failed = I18n.t('project_studio.source_create_failed');
  const text = String(error?.message ?? '').replace(/^protocol error \w+:\s*/, '');
  if (NO_SPACE.test(text)) return `${failed}. ${t('problem_space')} ${t('hint_space_add', { action })}`;
  return `${failed}: ${withoutIds(text)}`;
}

// Lines of the live log, in the order they have to be tried: the text of an error
// may contain the wording of a later one.
const LOG_LINES = [
  [/^(?<path>.+?): model backend unavailable, retrying in (?<seconds>\d+) s \(/, 'log_retry'],
  [/^(?<path>.+?): TentaGraf failed: (?<reason>[^]+)$/, 'log_graph_failed'],
  [/^TentaGraf vectors could not be recomputed: (?<reason>[^]+)$/, 'log_vectors_failed'],
  [/^(?<path>.+?) skipped: (?<reason>[^]+)$/, 'log_skipped'],
  [/^(?<path>.+?) failed: (?<reason>[^]+)$/, 'log_failed'],
  [/^waiting for a free ingest slot$/, 'log_waiting'],
  [/^queued behind (?<count>\d+) ingest job/, 'log_queued'],
  [/^indexing (?<count>\d+) file/, 'log_indexing'],
  [/^TentaGraf is on\b/, 'log_graph_on'],
  [/^recomputing TentaGraf vectors$/, 'log_vectors'],
  [/^TentaGraf vectors recomputed:/, 'log_vectors_done'],
  [/^(?<count>\d+) file\(s\) were indexed with fragments that no longer match/, 'log_rewritten'],
];

/// One line of the live log and the advice that goes with it. `text` is the path for a
/// line of the kind `file`. A line this list does not know is left out: it is the
/// server's own wording and may quote an error.
export function ingestLogLine(kind, raw, canChange = true) {
  const text = String(raw ?? '');
  if (kind === 'file') return { text, hint: '' };
  for (const [pattern, key] of LOG_LINES) {
    const found = pattern.exec(text);
    if (!found) continue;
    const { path, seconds, count, reason } = found.groups ?? {};
    const problem = fileProblem(reason, canChange);
    return { text: t(key, { path, seconds, count: Number(count), reason: problem?.cause ?? '' }), hint: problem?.hint ?? '' };
  }
  return { text: '', hint: '' };
}

/// Whether the server refused a file because the reader has no right to it or it is gone.
export const isOutOfReach = (error) => ['PolicyDenied', 'NotFound', 'AuthRequired', 'AppUnavailable'].includes(error?.code);

/// Why the original of a file is not shown or not downloaded, and whether asking again may help.
export function originalProblem(error) {
  const text = String(error?.message ?? '');
  if (text === 'attachment_stream_reload') return { text: t('original_reload'), again: false };
  if (text === 'attachment_stream_unavailable') return { text: I18n.t(`project_studio.${text}`), again: false };
  if (isOutOfReach(error) || /access denied|(?:file|project) not found/i.test(text)) return { text: t('index_denied'), again: false };
  if (/cannot be drawn/.test(text)) return { text: t('original_not_drawn'), again: false };
  if (/missing or damaged/.test(text)) return { text: `${t('problem_content')} ${t('original_damaged')}`, again: false };
  if (/no stored content/.test(text)) return { text: t('preview_no_content'), again: false };
  if (/replaced by another version/.test(text)) return { text: t('original_changed'), again: true };
  if (/another document is being read/.test(text)) return { text: t('original_busy'), again: true };
  return { text: t('original_failed'), again: true };
}

export function previewProblem(error) {
  const text = String(error?.message ?? '');
  if (/no stored content/i.test(text)) return t('preview_no_content');
  if (/no such file|file not found/i.test(text)) return t('problem_content');
  return `${I18n.t('project_studio.preview_failed')}: ${withoutIds(text)}`;
}
