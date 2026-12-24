// =============================================================================
// File: modules/chat.js - User-facing Chat app.
// Layout (mockups/chat-20261024): [conversation list | top bar of three equal
// cells (Decode, TTFT, Chat|Audio) / body / composer]. The body is a
// virtualized message list in text mode and the face stage (chat-audio-view.js)
// in audio mode; both belong to the same conversation, so switching keeps it.
// Virtualization: VirtualList mounted directly on .chat-body. The centred
// 736px column is achieved through padding-inline on .chat-body, so the vlist
// host stays full width and the scrollbar sits at the edge of the screen.
// The decode speed and TTFT in the bar come only from the stream of the
// active conversation (lib/chat-metrics.js), never from node-wide counters.
// Conversations: persisted locally per account and organization
// (lib/chat-history.js) - server history API is a future addition.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import {
  answerFiles, applyTurn, beginRepeat, hasSharedHistory, historyKey, loadHistory, saveHistory,
} from '/js/lib/chat-history.js';
import {
  MAX_FILES, MAX_FILE_BYTES, MAX_UNSENT_BYTES, addFile, addPicture, draftOf, forgetDraft, hasDraft, moveDraft,
  openDrafts, originalOf,
} from '/js/lib/chat-drafts.js';
import { PICTURE_TYPES, PictureRefused, pictureReaders, pictureStop, sendPicture } from '/js/lib/picture.js';
import { measureItemHeight, getDefaultFont, getDefaultLineHeight } from '/js/lib/text-measure.js';
import { createVirtualList } from '/js/lib/virtual-list.js';
import { renderMarkdown, extractPlainText } from '/js/lib/md-lite.js';
import { isStreamFault } from '/js/lib/stream-fault.js';
import { splitToolText } from '/js/lib/chat-tool-text.js';
import { DecodeMeter, SessionMetrics, sparkMarkup, fmtRate } from '/js/lib/chat-metrics.js';
import { TfWindow } from '/js/components/tf-window.js';
import FaceBackground from '/js/modules/faceBackground.js';
import { AudioPipeline } from '/js/modules/chat-audio.js';
import { createAudioView } from '/js/modules/chat-audio-view.js';
import { composerPicture, isPictureFile, pictureHeight, sentPicture, usedPicture } from '/js/modules/chat-picture.js';
import '/js/components/tf-agent-activity.js';
import '/js/components/tf-disclosure.js';
import { activityLabels, attachAgentActivity } from '/js/lib/agent-activity-bridge.js';
import { markWithoutTools, withoutToolsNote } from '/js/lib/tools-note.js';
import { protectionStop } from '/js/lib/protection-stop.js';
import { downloadGenerated, openGeneratedPdf, formatTag, formatSize } from '/js/lib/generated-documents.js';
import { downloadBytes } from '/js/lib/download.js';
import { serverText } from '/js/protocol/server-words.js';

// The seeded "Default Chat" flow (db/seed.rs) - the same id on every node.
// Chat has no flow picker: every turn, typed or spoken, runs on this one.
const DEFAULT_CHAT_FLOW_ID = '00000000-0000-4000-8000-000000000010';
const MAX_INPUT_CHARS = 4096;
const MIC_PLACEHOLDER = '🎤';
const STREAM_SAVE_MS = 400;
const SAMPLE_INTERVAL_MS = 1000;
const WEEK_MS = 7 * 86_400_000;
// What became of an answer is read from the database, so a server that takes longer is not there.
const CHECK_DEADLINE_MS = 10_000;
// How soon an answer still being written elsewhere is asked about again.
const RECHECK_MS = 3000;
// The server answers for this many questions at a time (dispatch/chat_turns.rs).
const REVIEW_PART = 200;

// What the texts about attachments (`attach_*`) say of the limits.
const ATTACH_LIMITS = { count: MAX_FILES, kb: MAX_FILE_BYTES / 1024, mb: MAX_UNSENT_BYTES / 1024 / 1024 };
// Such a text names the file and says what to do about it, so it takes longer to read.
const ATTACH_TOAST_MS = 9000;
const ATTACH_ACCEPT = `${PICTURE_TYPES},text/*,.md,.json,.csv,.log,.yaml,.yml,.toml,.xml,.html,.css,.js,.ts,.py,.rs,.go,.java,.c,.cpp,.h,.sh,.sql`;

// Reading column: 28px avatar + 12px gap; the user bubble is capped like the CSS.
const AVATAR_AND_GAP_PX = 28 + 12;
const USER_BUBBLE_MAX = 640;
const USER_BUBBLE_PADDING_PX = 28;
const FENCE_HEADER_PX = 30;
const THINK_COLLAPSED_PX = 40;
const TOOL_TEXT_COLLAPSED_PX = 46;
// One generated-file card under an answer (name, size line, buttons, gap).
const DOCUMENT_CARD_PX = 72;
// The "answers without tools" explanation, and the short label that follows it.
const TOOLS_NOTE_PX = 76;
const TOOLS_LABEL_PX = 34;

let conversations = [];
let activeConvId = null;
// Storage key of the account and organization the conversations on screen belong
// to; null while nobody is confirmed, and then nothing is shown or written.
let owner = null;
// Numbers the owner checks: an answer that comes after a newer check, a lost
// link, a changed session or leaving the screen is not acted on.
let ownerCheck = 0;
// The reader may open Zdarzenia, so an answer offers the way to its own run.
let canOpenRuns = false;
let vlist = null;
let listWidth = 736;
let nextMsgId = 1;
let searchFilter = '';

// Teardown for the per-session agent-activity run-events subscription. Re-bound
// on every conversation switch (each conversation is its own session scope).
let agentActivityTeardown = null;
// The Default Chat flow row, resolved once at mount(). Models (LLM/STT/TTS)
// are picked INSIDE that flow in the Flow Builder, so the browser sends no
// model id at all. null when the flow is missing.
let defaultChatFlow = null;

// One generation at a time: { conv, msg, meter, sampler, opened, unsub, cancelled, kind }.
let turn = null;
// Requests that find out what became of an answer, by message; the newest one counts.
const checks = new WeakMap();
// Executions this page has sent. Their streams end with it, so it may stop them; any other one
// belongs to another window.
const sentTurns = new Set();
let recheckTimer = null;
// The conversation whose unsent message waits until its last answer is known.
let queuedConv = null;
// The question an agent of this conversation waits on (the activity widget's
// `pendingQuestion()`), or null. While it waits, the composer is its answer.
let pendingAsk = null;
// Decode/TTFT series per conversation, seeded from the answers already stored.
const metricsByConv = new Map();
let userInitials = '?';
// The window with a file of a sent question, while one is open.
let fileWindow = null;
// Conversation the open ⋮ menu belongs to.
let menuConvId = null;

// Server link as the UI sees it; the platform overlay owns the reconnect UI.
let conn = { lost: false };
let offLifecycle = null;
let offSession = null;

let audioView = null;
let faceHandle = null;
let assistantPortrait = null;
let audioPipeline = null;
let audioUi = { state: 'idle', text: '' };
let escKeyHandler = null;
let pageHideHandler = null;
let spaceKeydownHandler = null;
let spaceKeyupHandler = null;
let spaceHeld = false;
let bodyResizeObserver = null;

const t = (key, vars) => I18n.t(`chat.${key}`, vars);

// ---- Persistence ---------------------------------------------------------

function saveConversations() {
  if (!owner) return;
  const kept = saveHistory(owner, conversations);
  // A full browser drops the oldest conversations, and nobody can come back to what was unsent
  // in them. The one on screen still has its composer.
  if (kept !== conversations) {
    for (const { id } of conversations) if (id !== activeConvId && !kept.some((c) => c.id === id)) forgetDraft(id);
  }
  conversations = kept;
}

function newConversation() {
  const id = `c${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  return {
    id,
    // Empty until the first message names it or the user renames it; the list
    // shows the localized "new conversation" label meanwhile.
    title: '',
    renamed: false,
    createdAt: Date.now(),
    updatedAt: Date.now(),
    messages: [],
    mode: 'text',
    // `language` is the per-conversation transcription language, overwritten
    // from I18n.getLanguage() when the pipeline starts.
    audioConfig: { language: 'pl' },
  };
}

// Conversations stored by older builds: no mode, no audio config, and a
// localized placeholder saved as the title of an empty conversation.
function migrateConversations(list) {
  for (const c of list) {
    if (typeof c.mode !== 'string') c.mode = 'text';
    if (!c.audioConfig || typeof c.audioConfig !== 'object') c.audioConfig = { language: 'pl' };
    if (typeof c.renamed !== 'boolean') c.renamed = false;
    if (!c.renamed && c.messages.length === 0) c.title = '';
    for (const m of c.messages) delete m.modelLabel;
  }
}

// Takes everything that belongs to the current owner off the screen. An answer
// still arriving keeps, in that owner's storage, the part that came.
function closeHistory() {
  closeFile();
  if (turn) {
    abandonTurn(turn);
    saveConversations();
  }
  clearTimeout(saveTimer);
  saveTimer = null;
  clearTimeout(recheckTimer);
  stopAudioPipeline();
  owner = null;
  canOpenRuns = false;
  conversations = [];
  activeConvId = null;
  menuConvId = null;
  nextMsgId = 1;
  metricsByConv.clear();
  foldOpenState.clear();
  searchFilter = '';
  userInitials = '?';
}

// Finds out who is signed in and in which organization, and opens that
// person's conversations. Answers false when the result came too late to use.
async function openHistory() {
  const check = ++ownerCheck;
  const me = await ApiBinary.one('authMeRequest').catch((err) => {
    console.warn('[chat] cannot tell whose conversations to open:', err?.message);
    return null;
  });
  if (check !== ownerCheck) return false;
  const next = me ? historyKey(me) : null;
  if (next !== owner) {
    closeHistory();
    owner = next;
    if (owner) {
      openDrafts(owner);
      conversations = loadHistory(owner);
      migrateConversations(conversations);
      activeConvId = conversations[0]?.id || null;
      for (const c of conversations) for (const m of c.messages) nextMsgId = Math.max(nextMsgId, m.id + 1);
    }
  }
  if (me) {
    userInitials = me.username.slice(0, 2).toUpperCase();
    canOpenRuns = ['events.read', 'events.read_all'].some((right) => me.orgPermissions?.includes(right));
  }
  return true;
}

// Repaints the whole screen for the conversations now open.
function showHistory() {
  const search = byId('chat-search');
  if (search) search.value = '';
  showDraft();
  onQuestionChange(null);
  rebindAgentActivity();
  renderConvList();
  applyMode(activeConv());
  updateMetrics();
}

// Nothing may be written before it is known whose conversation it is.
function ownerKnown() {
  if (!owner) toast(t('history_unavailable'), 'error');
  return !!owner;
}

function onSessionChange() {
  ownerCheck += 1;
  closeHistory();
  showHistory();
}

function activeConv() {
  return conversations.find((c) => c.id === activeConvId) || null;
}

function convTitle(conv) {
  return conv.title || t('new_conversation');
}

function isVoiceConv(conv) {
  return conv.mode === 'audio' || conv.messages.some((m) => m.via === 'voice');
}

// ---- Small helpers -------------------------------------------------------

function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

function clock(ts) {
  if (!ts) return '';
  const d = new Date(ts);
  const pad = (n) => String(n).padStart(2, '0');
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

// Translation strings mark emphasis with <b>; everything else stays inert text.
function richText(text) {
  return escapeHtml(text).replaceAll('&lt;b&gt;', '<b>').replaceAll('&lt;/b&gt;', '</b>');
}

function lang() {
  return (I18n.getLanguage && I18n.getLanguage()) || 'en';
}

// One line, whatever the message looked like.
function titleFrom(text) {
  const line = text.replace(/\s+/g, ' ').trim();
  return line.slice(0, 40) + (line.length > 40 ? '…' : '');
}

function startOfToday() {
  const now = new Date();
  return new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
}

// ---- Conversation list ---------------------------------------------------

function groupByDay(items) {
  const today0 = startOfToday();
  const yesterday0 = today0 - 86_400_000;
  const buckets = [
    { label: t('day_now'), items: [] },
    { label: t('day_today'), items: [] },
    { label: t('day_yesterday'), items: [] },
    { label: t('day_week'), items: [] },
    { label: t('day_earlier'), items: [] },
  ];
  for (const c of items) {
    if (c.messages.length === 0) buckets[0].items.push(c);
    else if (c.updatedAt >= today0) buckets[1].items.push(c);
    else if (c.updatedAt >= yesterday0) buckets[2].items.push(c);
    else if (c.updatedAt >= today0 - WEEK_MS) buckets[3].items.push(c);
    else buckets[4].items.push(c);
  }
  return buckets.filter((b) => b.items.length > 0);
}

// Time of day for today and yesterday, weekday within the last week, else date.
function convWhen(conv) {
  const today0 = startOfToday();
  const ts = conv.updatedAt;
  if (ts >= today0 - 86_400_000) return clock(ts);
  const d = new Date(ts);
  if (ts >= today0 - WEEK_MS) return new Intl.DateTimeFormat(lang(), { weekday: 'short' }).format(d);
  const pad = (n) => String(n).padStart(2, '0');
  return `${pad(d.getDate())}.${pad(d.getMonth() + 1)}`;
}

function convMeta(conv) {
  const when = convWhen(conv);
  // The composer shows the draft of the active conversation itself.
  const unsent = conv.id !== activeConvId && hasDraft(conv.id) ? t('conv_unsent') : '';
  if (conv.messages.length === 0) return unsent || t('conv_empty');
  return [isVoiceConv(conv) ? t('voice_meta', { time: when }) : when, unsent].filter(Boolean).join(' · ');
}

function convMatches(conv, needle) {
  if (convTitle(conv).toLowerCase().includes(needle)) return true;
  return conv.messages.some((m) => extractPlainText(m.text || '').toLowerCase().includes(needle));
}

function renderConvItem(conv) {
  const isActive = conv.id === activeConvId;
  const voice = isVoiceConv(conv);
  const live = isActive && conv.mode === 'audio';
  return `
    <div class="conv-item${isActive ? ' active' : ''}" data-conv-id="${escapeHtml(conv.id)}" role="button" tabindex="0">
      <div class="conv-item__title">${voice ? sprite('mic') : (conv.messages.length === 0 ? sprite('message') : '')}<span>${escapeHtml(convTitle(conv))}</span>${live ? '<span class="conv-live" aria-hidden="true"></span>' : ''}</div>
      <div class="conv-item__meta">${escapeHtml(convMeta(conv))}</div>
      <tf-button class="conv-more" variant="ghost" size="sm" icon="more-v" data-conv-more="${escapeHtml(conv.id)}"
        aria-label="${escapeHtml(t('conv_more'))}" aria-haspopup="menu"></tf-button>
    </div>`;
}

function renderConvList() {
  const host = byId('chat-conv-list');
  if (!host) return;
  const needle = searchFilter.trim().toLowerCase();
  const filtered = (needle ? conversations.filter((c) => convMatches(c, needle)) : conversations.slice())
    .sort((a, b) => b.updatedAt - a.updatedAt);
  const foot = byId('chat-conv-foot');
  if (foot) {
    foot.textContent = owner ? t('conv_footer', { count: conversations.length }) : t('history_unavailable');
    if (owner && hasSharedHistory()) {
      const note = document.createElement('p');
      note.textContent = t('history_unassigned');
      foot.append(note);
    }
  }
  if (filtered.length === 0) {
    host.innerHTML = `<div class="conv-empty">${escapeHtml(t('no_conversations'))}</div>`;
    return;
  }
  host.innerHTML = groupByDay(filtered)
    .map((g) => `<div class="conv-grp">${escapeHtml(g.label)}</div>${g.items.map(renderConvItem).join('')}`)
    .join('');
}

function closeDrawer() {
  byId('chat-shell')?.classList.remove('conv-open');
}

// ---- Message rendering ---------------------------------------------------

// Which folds of the answers are open: <think> blocks (keyed by lib/md-lite.js) and tool calls
// written as text. The virtualizer re-renders bubbles on scroll, and without this map a fold
// would lose `open`.
const foldOpenState = new Map();
const FOLDS = '[data-think-key], [data-fold-key]';
const foldKey = (el) => el?.dataset?.thinkKey ?? el?.dataset?.foldKey;

function whoLine(msg) {
  const name = msg.role === 'user' ? t('you') : t('assistant');
  return `${escapeHtml(name)} · ${escapeHtml(clock(msg.ts))}`;
}

// A file name with its end always in sight; the whole of it is in the bubble. `place` is where the
// file stands in its message. It can be taken out of one being written, and read in a sent one.
function fileChip(name, place, sent = false) {
  const label = escapeHtml(name);
  const chip = (attrs) => `<tf-chip icon="file" mono truncate="middle" ${attrs}>${label}</tf-chip>`;
  if (!sent) return `<tf-tooltip class="chat-file" fixed block text="${label}" data-file="${place}">${chip(`removable remove-label="${escapeHtml(t('attach_remove', { name }))}"`)}</tf-tooltip>`;
  const show = escapeHtml(t('file_show', { name }));
  return `<tf-tooltip class="chat-file" fixed block side="bottom" text="${show}">${chip(`clickable data-act="file" data-file="${place}" aria-haspopup="dialog" aria-label="${show}"`)}</tf-tooltip>`;
}

function attachmentChips(msg) {
  if (!msg.attachments?.length) return '';
  return `<div class="chat-msg__files">${msg.attachments.map((file, place) => fileChip(file.name, place, true)).join('')}</div>`;
}

// Files the answer created (core.document_create), one card each.
function documentCards(msg) {
  if (!msg.documents?.length) return '';
  const cards = msg.documents.map((d, i) => {
    const sub = [formatSize(d.sizeBytes, lang()), d.purposeName].filter(Boolean).join(' · ');
    const open = d.format === 'pdf'
      ? `<tf-button variant="secondary" size="sm" icon="eye" data-act="doc-open" data-doc="${i}">${escapeHtml(t('doc_open'))}</tf-button>`
      : '';
    return `
      <div class="chat-doc">
        <div class="chat-doc__info">
          <div class="chat-doc__name">${formatTag(d.format)}<span>${escapeHtml(d.fileName)}</span></div>
          <div class="chat-doc__sub">${escapeHtml(sub)}</div>
        </div>
        <div class="chat-doc__btns">
          <tf-button variant="primary" size="sm" icon="download" data-act="doc-download" data-doc="${i}">${escapeHtml(t('doc_download'))}</tf-button>
          ${open}
        </div>
      </div>`;
  }).join('');
  return `<div class="chat-docs">${cards}</div>`;
}

function metaChips(msg) {
  const p = msg.perf || {};
  const chips = [];
  if (p.decodeTps > 0) chips.push(`<tf-chip tag variant="outline" mono status="accent" icon="zap">${escapeHtml(fmtRate(p.decodeTps, lang()))} ${escapeHtml(t('perf_decode'))}</tf-chip>`);
  if (p.ttftMs > 0) chips.push(`<tf-chip tag variant="outline" mono status="neutral">${escapeHtml(t('perf_ttft'))} ${Math.round(p.ttftMs)} ms</tf-chip>`);
  if (p.completionTokens > 0) chips.push(`<tf-chip tag variant="outline" mono status="neutral">${Math.round(p.completionTokens)} ${escapeHtml(t('perf_tokens'))}</tf-chip>`);
  if (msg.late) chips.push(`<tf-chip tag variant="outline" status="neutral">${escapeHtml(t('stored_before_stop'))}</tf-chip>`);
  return chips.join('');
}

// What each failure says; a fragment is only "kept" when there is one.
const FAILURE_TEXT = {
  interrupted: { kept: 'err_interrupted', none: 'err_interrupted_empty' },
  fault: { kept: 'err_generic', none: 'err_generic_empty' },
  unavailable: { kept: 'unavailable', none: 'unavailable' },
  empty: { kept: 'err_generic', none: 'err_empty' },
};

function runButton(runId) {
  return runId && canOpenRuns
    ? `<tf-button variant="ghost" size="sm" icon="clock-glance" data-act="open-run" data-run="${escapeHtml(runId)}" label="${escapeHtml(I18n.t('governance.open_events'))}"></tf-button>`
    : '';
}

// Tool calls the model wrote as text above its answer. Folded, so that the answer is not lost
// below them; when there is nothing below, they are what the reader gets to see.
function toolText(msg, { calls, notation }, alone) {
  const key = `tools-${msg.id}`;
  const open = foldOpenState.get(key) ?? alone;
  const about = sentences(t('tool_text_note'), canOpenRuns && t('tool_text_events'));
  return `
    <tf-disclosure class="chat-tool-text" data-fold-key="${key}" label="${escapeHtml(t('tool_text', { count: calls }))}"${open ? ' open' : ''}>
      <p>${escapeHtml(about)}</p>
      <pre>${escapeHtml(notation.trim())}</pre>
    </tf-disclosure>`;
}

// The text of an answer on screen. While a question is asked again, its answer stays in sight
// until the new one has a first word.
function shownText(msg) {
  return msg.text || msg.previous?.text || '';
}

// What the reader can do about an answer, by the state it is in.
const ANSWER_ACTIONS = {
  regenerate: { label: 'regenerate', icon: 'refresh' },
  resume: { label: 'err_resume', icon: 'play' },
  resend: { label: 'resend', icon: 'send' },
  anew: { label: 'ask_anew', icon: 'send' },
  check: { label: 'check_again', icon: 'refresh' },
};

// Only the last question can be executed again, and only one the server knows by `turnId`. One
// that never got there is sent as it was. For any other the way to an answer is a new question.
function answerAction(conv, msg) {
  if (msg.check) return msg.check === 'failed' ? 'check' : null;
  if (msg !== conv.messages.at(-1) || msg.failed?.final) return null;
  const question = questionOf(conv, msg);
  // The conversation keeps a small copy of a picture, and that is not what the question was about.
  if (!question || (question.picture && !originalOf(question.picture.id))) return null;
  if (msg.unsent) return 'resend';
  if (!msg.turnId || msg.past) return 'anew';
  return msg.failed ? 'resume' : 'regenerate';
}

function notice({ tone, icon, title, message }, actions = '') {
  return `
    <div class="chat-msg__error">
      <tf-alert tone="${tone}"${icon ? ` icon="${icon}"` : ''} inline-actions title="${escapeHtml(title)}" message="${escapeHtml(message)}">
        ${actions ? `<div slot="actions">${actions}</div>` : ''}
      </tf-alert>
    </div>`;
}

const sentences = (...parts) => parts.filter(Boolean).join(' ');

// What there is to say about an answer that is not simply there; null for one that is.
// `notationOnly`: its whole text is tool calls written down.
function answerState(msg, action, notationOnly) {
  if (msg.check === 'running') return { tone: 'info', title: t('check_running'), message: t('check_running_text') };
  if (msg.check === 'failed') return { tone: 'warning', title: t('check_failed'), message: t('check_failed_text') };
  const after = sentences(msg.unsaved && t('outside'), action === 'anew' && t('ask_anew_hint'));
  if (msg.withheld) return { tone: 'warning', icon: 'lock', title: t('withheld'), message: sentences(t('withheld_text'), after) };
  if (msg.unsent) return { tone: msg.failed ? 'danger' : 'info', title: t('err_unsent'), message: sentences(msg.failed?.reason, after) };
  if (msg.failed) {
    const chars = (msg.text || '').length;
    const { reason } = msg.failed;
    // Its text speaks of resuming, which only some of the interrupted answers can be.
    const kind = msg.failed.kind === 'interrupted' && chars > 0 && action !== 'resume' ? 'fault' : msg.failed.kind;
    return {
      tone: 'danger',
      icon: 'alert',
      title: chars > 0 ? t('err_title', { count: chars }) : t('err_title_empty'),
      message: sentences(reason || t(FAILURE_TEXT[kind][chars > 0 ? 'kept' : 'none']), after),
    };
  }
  if (msg.stopped) return { tone: 'info', title: t('stopped'), message: after };
  if (notationOnly && !msg.documents?.length) return { tone: 'warning', title: t('tool_text_only'), message: sentences(t('tool_text_only_text'), after) };
  return null;
}

// Why the answer above is not the new one that was asked for.
function repeatNotice({ repeat: { kind, reason, runId, other }, unsaved }) {
  const why = reason || t({ stopped: 'repeat_stopped', interrupted: 'repeat_interrupted', unavailable: 'unavailable' }[kind] ?? 'repeat_failed');
  return notice({
    tone: kind === 'stopped' ? 'info' : 'warning',
    title: t(other ? 'repeat_other' : 'repeat_kept'),
    message: sentences(why, unsaved && t('outside')),
  }, runButton(runId));
}

function answerNotices(msg, state, action) {
  const button = action
    ? `<tf-button variant="secondary" size="sm" icon="${ANSWER_ACTIONS[action].icon}" data-act="${action}">${escapeHtml(t(ANSWER_ACTIONS[action].label))}</tf-button>`
    : '';
  const notices = [];
  if (state) notices.push(notice(state, button));
  if (msg.repeat && !msg.check) notices.push(repeatNotice(msg));
  else if (!state && msg.unsaved) notices.push(notice({ tone: 'info', title: t('outside_title'), message: t('outside') }));
  return notices.join('');
}

// The buttons beside an answer. What its notice already offers is not repeated here.
function answerButtons(conv, msg, state, action) {
  const copy = shownText(msg)
    ? `<tf-button variant="ghost" size="sm" icon="copy" data-act="copy" aria-label="${escapeHtml(t('copy'))}" title="${escapeHtml(t('copy'))}"></tf-button>`
    : '';
  let again = '<span class="chat-msg__acts-gap" aria-hidden="true"></span>';
  if (!state && action === 'regenerate') {
    const label = escapeHtml(t('regenerate'));
    again = `<tf-button variant="ghost" size="sm" icon="refresh" data-act="regenerate" aria-label="${label}" title="${label}"></tf-button>`;
  } else if (!state && action === 'anew') {
    again = `<tf-tooltip fixed text="${escapeHtml(t('ask_anew_hint'))}"><tf-button variant="ghost" size="sm" icon="send" data-act="anew">${escapeHtml(t('ask_anew'))}</tf-button></tf-tooltip>`;
  } else if (!state && msg === conv.messages.at(-1)) {
    const why = escapeHtml(t('repeat_unavailable'));
    again = `<tf-tooltip fixed text="${why}"><span tabindex="0" role="note" aria-label="${why}"><tf-button variant="ghost" size="sm" icon="refresh" disabled></tf-button></span></tf-tooltip>`;
  }
  return `<span class="chat-msg__acts">${copy}${again}</span>`;
}

// The entry animation belongs to the first insertion only: updateTail
// rewrites the tail's markup on every token, and a CSS animation restarts
// with each new element.
const enteredMessages = new WeakSet();
function enterClass(msg) {
  if (enteredMessages.has(msg)) return '';
  enteredMessages.add(msg);
  return ' chat-msg--enter';
}

// A model gets a picture with its own question only, so a later one does not reach back to it.
// Null while that question still waits for its answer.
function usedPictureOf(conv, msg) {
  if (!msg.picture) return null;
  const answer = conv.messages[conv.messages.indexOf(msg) + 1];
  if (!answer || answer.streaming || answer.check || answerAction(conv, answer) === 'resend') return null;
  return { again: !!originalOf(msg.picture.id) };
}

function renderMessage(msg) {
  const conv = activeConv();
  const isUser = msg.role === 'user';
  const streaming = msg.streaming === true;
  if (isUser) {
    return `
      <div class="chat-msg user${enterClass(msg)}" data-msg-id="${msg.id}">
        <div class="chat-msg__av" aria-hidden="true">${escapeHtml(userInitials)}</div>
        <div class="chat-msg__body">
          <div class="chat-msg__who">${whoLine(msg)}</div>
          ${sentPicture(msg.picture)}
          ${attachmentChips(msg)}
          <div class="chat-msg__txt">${escapeHtml(msg.text || '').replaceAll('\n', '<br>')}</div>
          ${usedPicture(usedPictureOf(conv, msg))}
        </div>
      </div>`;
  }
  const written = splitToolText(shownText(msg), { streaming });
  const hasText = written.rest.trim().length > 0;
  const notationOnly = written.calls > 0 && !hasText;
  const body = hasText
    ? renderMarkdown(written.rest, { streaming, thinkKeyPrefix: String(msg.id), getThinkOpen: (key) => foldOpenState.get(key) })
    : '';
  const caret = streaming ? '<span class="chat-caret"></span>' : '';
  // The caret has to sit inside the last block, or it lands on a line of its own.
  const bodyWithCaret = /<\/code><\/pre><\/div>$/.test(body)
    ? body.replace(/<\/code><\/pre><\/div>$/, `${caret}</code></pre></div>`)
    : /<\/(?:p|li)>(?:\s*<\/(?:ul|ol)>)*\s*$/.test(body)
    ? body.replace(/(<\/(?:p|li)>(?:\s*<\/(?:ul|ol)>)*\s*)$/, `${caret}$1`)
    : body + caret;
  // What the answer waits for: the dots until its first text, and beside them
  // the live step ("myśli…", "narzędzie · search_web") for the whole turn.
  const dots = streaming && !hasText
    ? '<span class="chat-typing" aria-hidden="true"><span></span><span></span><span></span></span>'
    : '';
  // Until the server said what became of an answer, there is nothing else to say or do about it.
  const quiet = streaming || msg.check === 'asking';
  const step = streaming ? msg.status : quiet && t('check_asking');
  const status = step ? `<span class="chat-status__text">${escapeHtml(step)}</span>` : '';
  const waiting = dots || status
    ? `<div class="chat-status" role="status" aria-live="polite">${dots}${status}</div>`
    : '';
  const action = quiet ? null : answerAction(conv, msg);
  const state = quiet ? null : answerState(msg, action, notationOnly);
  const chips = msg.check || msg.failed ? '' : metaChips(msg);
  return `
    <div class="chat-msg ai${enterClass(msg)}" data-msg-id="${msg.id}">
      <div class="chat-msg__av" aria-hidden="true">${sprite('sparkles')}</div>
      <div class="chat-msg__body">
        <div class="chat-msg__who">${whoLine(msg)}</div>
        ${written.calls ? toolText(msg, written, notationOnly && !streaming) : ''}
        <div class="chat-msg__txt">${bodyWithCaret}</div>
        ${waiting}
        ${withoutToolsNote(msg)}
        ${streaming ? '' : documentCards(msg)}
        ${quiet ? '' : `${answerNotices(msg, state, action)}
        <div class="chat-msg__meta">${chips}${runButton(msg.runId)}${answerButtons(conv, msg, state, action)}</div>`}
      </div>
    </div>`;
}

// ---- Height heuristics ---------------------------------------------------

// itemHeight is a heuristic (the virtualizer measures real heights once an item
// is on screen). Fences and <think> blocks get fixed-cost extras instead of
// per-segment monospace measurement.
function itemHeight(msg) {
  const inner = listWidth || 736;
  const isUser = msg.role === 'user';
  const colWidth = inner - AVATAR_AND_GAP_PX;
  const bubbleMax = isUser ? Math.min(USER_BUBBLE_MAX, colWidth * 0.8) - USER_BUBBLE_PADDING_PX : colWidth;
  const { calls, rest: text } = isUser ? { calls: 0, rest: shownText(msg) } : splitToolText(shownText(msg));

  let extra = calls ? TOOL_TEXT_COLLAPSED_PX : 0;
  let measured = text;
  if (!isUser) {
    extra += Math.floor((text.match(/```/g) || []).length / 2) * FENCE_HEADER_PX;
    // A <think> block is collapsed in the DOM, so its text does not count toward
    // the height; only the chip does. `</think>` without a preceding `<think>`
    // means everything before the tag is thinking.
    let stripped = text;
    let blocks = 0;
    stripped = stripped.replace(/<think(?:ing)?>([\s\S]*?)<\/think(?:ing)?>/gi, () => { blocks += 1; return ''; });
    const lastClose = stripped.search(/<\/think(?:ing)?>[^<]*$/i);
    if (lastClose >= 0) {
      stripped = stripped.slice(stripped.indexOf('>', lastClose) + 1);
      blocks += 1;
    }
    extra += blocks * THINK_COLLAPSED_PX;
    measured = stripped;
  }
  const txt = measureItemHeight(measured || ' ', {
    font: getDefaultFont(),
    maxWidth: Math.max(80, bubbleMax),
    lineHeight: getDefaultLineHeight(),
  });
  if (!isUser) extra += (msg.documents?.length || 0) * DOCUMENT_CARD_PX;
  if (msg.picture) extra += pictureHeight(msg.picture);
  if (msg.withoutTools) extra += msg.withoutTools === 'first' ? TOOLS_NOTE_PX : TOOLS_LABEL_PX;
  const chrome = isUser ? 22 + 24 : 22 + 44;
  // + the 20px gap that is real padding-bottom on .vlist-item.
  return Math.max(64, txt + extra + chrome + 20);
}

// ---- Body: empty state / virtual list ------------------------------------

function computeInnerWidth(host) {
  const cs = window.getComputedStyle(host);
  const pl = parseFloat(cs.paddingLeft) || 0;
  const pr = parseFloat(cs.paddingRight) || 0;
  return Math.max(80, host.clientWidth - pl - pr);
}

// Delegated `toggle` listener of the folds, bound once per host.
function ensureFoldListener(host) {
  if (!host || host.dataset.foldToggleBound === '1') return;
  host.dataset.foldToggleBound = '1';
  host.addEventListener('toggle', ({ target }) => {
    const key = foldKey(target);
    // A fold drawn open reports that too, on every token of an answer being written.
    if (!key || foldOpenState.get(key) === target.open) return;
    foldOpenState.set(key, target.open);
    vlist?.remeasure();
  }, true);
}

function destroyList() {
  if (vlist) { vlist.destroy(); vlist = null; }
}

function emptyStateMarkup() {
  const cards = [
    ['code', 'sug_code', 'code'],
    ['file', 'sug_doc', 'doc'],
    ['gpu', 'sug_infra', 'infra'],
    ['mic', 'sug_voice', 'voice'],
  ].map(([icon, key, id]) => `
    <tf-button wrap variant="ghost" icon="${icon}" data-suggest="${id}"><b>${escapeHtml(t(`${key}_cat`))}</b><i>${escapeHtml(t(`${key}_text`))}</i></tf-button>`).join('');
  return `
    <div class="chat-empty"><div>
      <div class="chat-empty__ico">${sprite('sparkles')}</div>
      <h2>${escapeHtml(t('empty_title'))}</h2>
      <p>${escapeHtml(t('empty_text'))}</p>
      <div class="chat-suggest">${cards}</div>
    </div></div>`;
}

// Shows the list of the active conversation, or the empty state when it has no
// messages yet (the list is mounted lazily by the first message).
function mountBody() {
  const host = byId('chat-body');
  if (!host) return;
  destroyList();
  // A list opens at its end.
  showNewPill(false);
  const conv = activeConv();
  if (!conv || conv.messages.length === 0) {
    host.innerHTML = emptyStateMarkup();
    return;
  }
  host.innerHTML = '';
  mountVList(conv);
}

function mountVList(conv) {
  const host = byId('chat-body');
  if (!host) return;
  ensureFoldListener(host);
  listWidth = computeInnerWidth(host);
  destroyList();
  vlist = createVirtualList(host, {
    items: conv.messages,
    pinToBottom: true,
    measureHeights: true,
    overscan: 10,
    getItemHeight: (_i, msg) => itemHeight(msg),
    renderItem: (_i, msg) => renderMessage(msg),
    onScroll: (_top, _dist, { pinned }) => {
      if (pinned) showNewPill(false);
    },
  });
}

function remountIfWidthChanged() {
  const host = byId('chat-body');
  if (!host || !vlist) return;
  const w = computeInnerWidth(host);
  if (Math.abs(w - listWidth) > 1) {
    listWidth = w;
    vlist.refresh();
  }
}

function pushMessage(conv, msg) {
  // vlist.append shares the items reference with conv.messages; a separate
  // conv.messages.push would duplicate the entry.
  if (conv.mode === 'text' && conv.id === activeConvId) {
    if (!vlist) {
      conv.messages.push(msg);
      byId('chat-body').innerHTML = '';
      mountVList(conv);
    } else {
      vlist.append(msg);
    }
  } else {
    conv.messages.push(msg);
  }
  conv.updatedAt = Date.now();
  saveConversations();
  if (conv.mode === 'audio' && conv.id === activeConvId) audioView?.render(conv);
}

// Direct call (no rAF) - background tabs throttle rAF to <1Hz in Chrome, which
// would stall token rendering when the user switches away.
// Streamed text reaches storage while it arrives, so a reload mid-answer keeps
// the fragment the interrupted state promises.
let saveTimer = null;
function scheduleSave() {
  if (saveTimer) return;
  saveTimer = setTimeout(() => {
    saveTimer = null;
    saveConversations();
  }, STREAM_SAVE_MS);
}

function onStreamTick() {
  scheduleSave();
  const conv = activeConv();
  if (conv?.mode === 'audio') {
    audioView?.render(conv);
    return;
  }
  if (!vlist) return;
  const wasPinned = vlist.pinned;
  // The tail is drawn anew, and a fold the keyboard stands on must not drop it to the page.
  const focused = foldKey(document.activeElement?.closest(FOLDS));
  vlist.updateTail();
  if (focused && !document.activeElement?.closest(FOLDS)) {
    [...byId('chat-body').querySelectorAll(FOLDS)].find((fold) => foldKey(fold) === focused)
      ?.querySelector('summary')?.focus({ preventScroll: true });
  }
  showNewPill(!wasPinned);
}

// "New messages" lies over the end of the list and goes once that is in sight. Whoever got to it
// with the keyboard goes on in the composer: a control that is gone takes the focus with it.
function showNewPill(visible) {
  const pill = byId('chat-new-pill');
  if (!pill) return;
  if (!visible && pill.querySelector(':focus-visible')) byId('chat-input')?.focus();
  pill.classList.toggle('visible', visible);
}

// Re-renders every visible message: buttons that depend on position (the
// regenerate action sits on the newest answer only) need it after the list grew.
// The same items given again are drawn again, also where the reader has scrolled up.
function refreshList() {
  vlist?.setItems(vlist.items);
}

// ---- Top bar: decode speed and TTFT --------------------------------------

function metricsFor(conv) {
  let m = metricsByConv.get(conv.id);
  if (!m) {
    m = new SessionMetrics();
    m.seed(conv.messages.map((msg) => msg.perf));
    metricsByConv.set(conv.id, m);
  }
  return m;
}

function tipRows(stats) {
  const rate = (v) => `${fmtRate(v, lang())} ${t('perf_decode')}`;
  return [
    [t('tip_now'), rate(stats.cur)],
    [t('tip_avg'), rate(stats.avg)],
    [t('tip_minmax'), `${fmtRate(stats.min, lang())} · ${fmtRate(stats.max, lang())}`],
    [t('tip_samples'), String(stats.n)],
  ].map(([k, v]) => `<div class="tip-row"><span>${escapeHtml(k)}</span><span>${escapeHtml(v)}</span></div>`).join('');
}

function updateMetrics() {
  const hero = byId('chat-decode');
  if (!hero) return;
  const conv = activeConv();
  const metrics = conv ? metricsFor(conv) : null;
  const stats = metrics ? metrics.stats() : null;

  byId('m-cur').textContent = stats ? fmtRate(stats.cur, lang()) : '-';
  const sub = byId('m-sub');
  if (!stats) {
    sub.innerHTML = '';
  } else {
    const vars = { avg: fmtRate(stats.avg, lang()), n: stats.n };
    sub.innerHTML = richText(t('metric_avg', vars));
  }
  byId('m-spark').innerHTML = sparkMarkup(metrics ? metrics.values : [], stats ? stats.avg : 0);

  const tip = byId('m-tip');
  const head = `<b>${escapeHtml(t('tip_title'))}</b> `;
  tip.innerHTML = stats
    ? `${head}${richText(t('tip_body'))}${tipRows(stats)}`
    : `${head}${richText(t('tip_empty'))}`;

  hero.classList.toggle('has-data', !!stats);
  byId('m-ttft').textContent = metrics?.ttftMs ? String(metrics.ttftMs) : '-';
  byId('m-ttft-unit').hidden = !metrics?.ttftMs;
}

// ---- Connection ----------------------------------------------------------

// What the UI does when the server link drops or returns. A generation in
// flight cannot continue (its stream died with the socket), so it is marked
// interrupted, and the returning link brings word of what became of it; the
// voice pipeline is paused, not stopped.
function applyConnection() {
  updateMetrics();
  if (audioPipeline) audioPipeline.setSuspended(conn.lost);
  syncAudioView();
  if (!conn.lost) {
    reviewAnswers();
    queueMicrotask(presentBackgroundResults);
    return;
  }
  if (turn) interruptTurn(turn);
}

// The stream died with the socket: what arrived stays, nothing is measured
// from a truncated answer and the server says later whether it has the rest.
function interruptTurn(tn) {
  abandonTurn(tn);
  discardTurnSamples(tn);
  tn.msg.failed = { kind: 'interrupted' };
  settleTurn(tn);
  if (tn.kind === 'voice') audioPipeline?.feedAssistantError();
}

// A voice turn that failed before any transcript arrived has nothing to show:
// the mic placeholder would read "recognizing…" forever.
function dropUnrecognizedUtterance(tn) {
  if (tn.kind !== 'voice' || tn.userMsg?.text !== MIC_PLACEHOLDER) return false;
  tn.conv.messages = tn.conv.messages.filter((m) => m !== tn.userMsg && m !== tn.msg);
  return true;
}

// The transport reports its own loss as a synthetic end-of-stream frame.
function isTransportLoss(end) {
  return end?._variant === 'StreamBody.Closed';
}

function onLifecycle(ev) {
  if (ev.type === 'open') {
    resumeConnection();
  } else if (ev.type === 'disconnected' || ev.type === 'close' || ev.type === 'reconnect-scheduled') {
    ownerCheck += 1;
    conn.lost = true;
    applyConnection();
  }
}

// The new socket may carry another session, or the account may have moved to
// another organization meanwhile: nothing goes out before that is known.
async function resumeConnection() {
  const before = owner;
  if (!(await openHistory())) return;
  conn = { lost: false };
  if (owner !== before) showHistory();
  applyConnection();
}

// ---- Generation turns ----------------------------------------------------

function beginTurn(conv, msg, kind) {
  const meter = new DecodeMeter();
  const metrics = metricsFor(conv);
  const tn = { conv, msg, meter, sampler: null, opened: null, unsub: null, cancelled: false, kind, pushed: 0 };
  tn.sampler = setInterval(() => {
    const rate = meter.sample();
    if (rate === null) return;
    metrics.push(rate);
    if (rate > 0) tn.pushed += 1;
    if (conv.id === activeConvId) updateMetrics();
  }, SAMPLE_INTERVAL_MS);
  turn = tn;
  setSendMode(true);
  return tn;
}

// An answer that did not finish says nothing about decode speed: the samples
// it fed the session series are taken back.
function discardTurnSamples(tn) {
  metricsFor(tn.conv).drop(tn.pushed);
  tn.pushed = 0;
}

function attachUnsub(tn, promise) {
  tn.opened = promise.then((unsub) => {
    tn.unsub = unsub;
    if (tn.cancelled) unsub();
  }).catch((err) => failTurn(tn, err));
}

// Stops listening to a turn's stream without touching its message.
function abandonTurn(tn) {
  tn.cancelled = true;
  clearInterval(tn.sampler);
  tn.sending?.abort();
  try { tn.unsub?.(); } catch { /* the socket may already be gone */ }
  if (turn === tn) turn = null;
  setSendMode(false);
}

function turnDelta(tn) {
  const first = tn.meter.firstAt === null;
  tn.meter.delta();
  if (first) {
    const metrics = metricsFor(tn.conv);
    metrics.setTtft(tn.meter.ttftMs);
    if (tn.conv.id === activeConvId) updateMetrics();
  }
}

// Records what the finished answer measured. The server's own numbers win over
// the browser's: they exclude network jitter between chunks.
function finishMetrics(tn, end) {
  const metrics = metricsFor(tn.conv);
  const serverTps = Number(end?.decodeTps) || 0;
  const serverTtft = Number(end?.ttftMs) || 0;
  const rate = serverTps > 0 ? serverTps : tn.meter.overall();
  const ttft = serverTtft > 0 ? serverTtft : tn.meter.ttftMs;
  if (!tn.meter.sampled && rate) metrics.push(rate);
  if (ttft) metrics.setTtft(ttft);
  tn.msg.perf = {
    decodeTps: rate || 0,
    ttftMs: ttft || 0,
    completionTokens: Number(end?.completionTokens) || 0,
    promptTokens: Number(end?.promptTokens) || 0,
    totalMs: Number(end?.totalMs) || 0,
  };
}

// The stream of a turn is over. Its answer is final here only when the server said it is in the
// conversation (`stored`); for any other the server is asked which answer stands. Returns whether
// anything of the turn is left to show.
function settleTurn(tn, stored = false) {
  clearInterval(tn.sampler);
  if (turn === tn) turn = null;
  setSendMode(false);
  const { conv, msg } = tn;
  msg.streaming = false;
  msg.status = '';
  const heard = stored || !dropUnrecognizedUtterance(tn);
  if (stored) applyTurn(msg, { state: 'Answered', answer: { turnId: msg.turnId, stored } });
  else if (heard) checkAnswer(conv, msg, tn.opened);
  conv.updatedAt = Date.now();
  saveConversations();
  onStreamTick();
  // The question has something new to say too: its picture has been used.
  if (conv === activeConv() && questionOf(conv, msg)?.picture) refreshList();
  renderConvList();
  updateMetrics();
  queueMicrotask(presentBackgroundResults);
  return heard;
}

function failTurn(tn, err) {
  if (tn.cancelled) return;
  const raw = serverText(err);
  // Detail stays in the console: it can name a backend the UI must not show.
  console.warn('[chat] generation failed:', raw);
  discardTurnSamples(tn);
  if (conn.lost) {
    tn.msg.failed = { kind: 'interrupted' };
  } else {
    const files = refusedFiles(tn, raw);
    const picture = err instanceof PictureRefused ? err : pictureStop(raw);
    tn.msg.failed = {
      kind: /no model/i.test(raw) ? 'unavailable' : 'fault',
      reason: protectionStop(raw) || files || picture?.message || refusedRepeat(raw) || (/no right to use/.test(raw) ? t('err_no_right') : ''),
      // The same files would be refused again, and so would the same picture once it arrived.
      final: files !== '' || (!!picture && picture.reason !== 'gone'),
    };
  }
  if (tn.msg.previous && /repeat refused \((?:unavailable|changed)\)/.test(raw)) tn.msg.previous.past = true;
  if (!settleTurn(tn)) toast(t('audio_stt_failed'), 'error');
  if (tn.kind === 'voice' && audioPipeline) audioPipeline.feedAssistantError(err);
}

// A stream that ended without a single token is a failed answer, not a finished one.
function emptyAnswer(tn) {
  discardTurnSamples(tn);
  tn.msg.failed = { kind: 'empty' };
  if (!settleTurn(tn)) toast(t('audio_empty_transcript'), 'info');
}

// Ends a turn its reader no longer wants: the server stream is closed, which cancels the
// generation upstream. What arrived stays, unless the answer had been stored before that.
function cutTurn(tn) {
  abandonTurn(tn);
  tn.msg.stopped = true;
  finishMetrics(tn, null);
  settleTurn(tn);
}

function stopTurn() {
  const tn = turn;
  if (!tn) return;
  cutTurn(tn);
  if (tn.kind === 'voice') audioPipeline?.abort();
}

// ---- What became of an answer --------------------------------------------

function askTurns(conv, messages, { stop, texts }) {
  const turnIds = messages.map((msg) => msg.turnId);
  return ApiBinary.action('chatTurnsRequest', { sessionId: conv.id, turnIds, stop, texts }, { timeoutMs: CHECK_DEADLINE_MS })
    .then(({ turns }) => turns)
    .catch((err) => {
      console.warn('[chat] cannot tell what became of an answer:', err?.message);
      return null;
    });
}

// Finds out what became of an answer whose end was not seen here, and brings it to that. The
// answer may have been stored just before the stop, and only the server knows. `opened` settles
// once the question is on its way, because a stop must not overtake it.
function checkAnswer(conv, msg, opened = null) {
  // One written in another window is still being written until it is known otherwise.
  if (msg.check !== 'running') msg.check = 'asking';
  // The returning link asks (reviewAnswers).
  if (conn.lost) return;
  const asking = (async () => {
    await opened;
    const turns = await askTurns(conv, [msg], { stop: sentTurns.has(msg.turnId), texts: true });
    if (checks.get(msg) !== asking) return;
    checks.delete(msg);
    // Somebody else may be signed in by now, or the conversation deleted.
    if (!conversations.includes(conv)) return;
    if (turns) applyTurn(msg, turns[0]);
    else if (!conn.lost) msg.check = 'failed';
    answerChanged(conv);
  })();
  checks.set(msg, asking);
}

// Asks about every answer of the conversation on screen. One may have been replaced in another
// window, or made from a document its reader has since lost the right to.
async function reviewAnswers() {
  const conv = activeConv();
  if (!conv || conn.lost) return;
  const known = conv.messages.filter((msg) => msg.turnId && !msg.streaming);
  for (const msg of known) if (msg.check) checkAnswer(conv, msg);
  const settled = known.filter((msg) => !msg.check);
  let changed = false;
  for (let at = 0; at < settled.length; at += REVIEW_PART) {
    const part = settled.slice(at, at + REVIEW_PART);
    const turns = await askTurns(conv, part, { stop: false, texts: false });
    if (!turns || !conversations.includes(conv)) break;
    turns.forEach((status, i) => {
      const msg = part[i];
      // The question was asked again meanwhile.
      if (msg.streaming || msg.check || msg.turnId !== status.turnId) return;
      const before = JSON.stringify(msg);
      const { state, answer } = status;
      const missing = msg.withheld || msg.failed || msg.stopped || answer?.turnId !== msg.turnId;
      if (state === 'Answered' && answer.stored && missing) checkAnswer(conv, msg);
      else applyTurn(msg, status);
      changed ||= JSON.stringify(msg) !== before;
    });
  }
  if (changed) answerChanged(conv);
}

function answerChanged(conv) {
  if (!conversations.includes(conv)) return;
  saveConversations();
  if (conv !== activeConv()) return;
  if (conv.mode === 'audio') audioView?.render(conv);
  else refreshList();
  queueMicrotask(presentBackgroundResults);
  clearTimeout(recheckTimer);
  const elsewhere = conv.messages.filter((msg) => msg.check === 'running');
  if (!elsewhere.length) return;
  recheckTimer = setTimeout(() => {
    if (conv === activeConv()) for (const msg of elsewhere) checkAnswer(conv, msg);
  }, RECHECK_MS);
}

// Waits until it is known what became of the last answer: a question sent sooner could be read
// before that answer is stored. Answers false when the reader has gone on to something else.
async function lastAnswerKnown(conv) {
  for (let check; (check = checks.get(conv.messages.at(-1))); ) await check;
  return conv === activeConv() && !turn && !conn.lost;
}

const REFUSED_FILES = /chat attachments? (?:(\d+) )?refused \((limit|name|too_big|binary|empty)\)/;

// Why the server turned the files of a question down; '' for any other failure. It tells a file
// by its place, because its log must not hold what the file is called.
function refusedFiles(tn, raw) {
  const [, place, reason] = REFUSED_FILES.exec(raw) ?? [];
  if (!reason) return '';
  const { messages } = tn.conv;
  const name = messages[messages.indexOf(tn.msg) - 1]?.attachments?.[place - 1]?.name ?? '';
  return t(`attach_${reason}`, { ...ATTACH_LIMITS, name });
}

// Why the server would not execute the question (flow_engine/chat_turn.rs); '' for any other failure.
function refusedRepeat(raw) {
  const [, reason] = /chat repeat refused \((unavailable|changed|running)\)/.exec(raw) ?? [];
  return reason ? t(`repeat_${reason}`) : '';
}

// The server names the run once Events holds it, before the first token, so a stopped or failed
// answer leads to its own run too.
function bindRun(msg, runId) {
  msg.runId = runId;
  scheduleSave();
}

// An answer about to be written. This page names its execution before anything is sent, so it can
// ask what became of it even when not a word came back.
function newAnswer(fields) {
  return { id: nextMsgId++, role: 'assistant', text: '', ts: Date.now(), streaming: true, turnId: crypto.randomUUID(), ...fields };
}

// Brings the picture of a question to the server and resolves to what the question names it by.
async function uploadPicture(tn, picture) {
  tn.sending = new AbortController();
  const onPart = (part) => {
    tn.msg.status = t('picture_sending', { percent: Math.round(part * 100) });
    onStreamTick();
  };
  onPart(0);
  const uploadId = await sendPicture(originalOf(picture.id), { signal: tn.sending.signal, onPart });
  tn.msg.status = activityLabels().thinking;
  tn.meter.restart();
  onStreamTick();
  return uploadId;
}

// `repeatOf` names the execution whose answer is written again; without it this is a new question.
function runTextTurn(conv, userMsg, assistantMsg, repeatOf = null) {
  if (!defaultChatFlow) {
    toast(t('unavailable'), 'error');
    return;
  }
  assistantMsg.streaming = true;
  assistantMsg.status = activityLabels().thinking;
  sentTurns.add(assistantMsg.turnId);
  // Whatever came back from delegated runs so far is read by this turn.
  if (background.pending.size === 0) background.undelivered = false;
  const tn = beginTurn(conv, assistantMsg, 'text');
  tn.fresh = true;
  const utf8 = new TextEncoder();
  const attachments = (userMsg.attachments ?? []).map((file) => ({ name: file.name, bytes: utf8.encode(file.content) }));
  const ask = (picture) => ApiBinary.subscribe(
    'chatStreamRequest',
    // conv.id is the flow session id - lets conversation_history / memory nodes
    // in Default Chat key off the conversation. The models come from the flow's
    // blocks; modelId names one only when they do not read the picture.
    { modelId: userMsg.picture?.model ?? '', userMessage: userMsg.text, attachments, picture, flowId: defaultChatFlow.id, sessionId: conv.id, turnId: assistantMsg.turnId, repeatOf },
    {
      onChunk: (body) => {
        if (tn.cancelled || body._variant !== 'ChatStreamChunkBody') return;
        if (body.runId) bindRun(assistantMsg, body.runId);
        if (!body.delta) return;
        // Its text names internals, so it is a turn failure, never part of the answer.
        if (isStreamFault(body.delta)) {
          failTurn(tn, new Error(body.delta.trim()));
          abandonTurn(tn);
          return;
        }
        turnDelta(tn);
        if (tn.fresh || tn.delegated) {
          assistantMsg.text = '';
          tn.fresh = false;
          tn.delegated = false;
        }
        assistantMsg.text += body.delta;
        conv.updatedAt = Date.now();
        onStreamTick();
      },
      onEnd: (end) => {
        if (tn.cancelled) return;
        if (isTransportLoss(end)) {
          interruptTurn(tn);
          return;
        }
        // ChatStreamEnd.text is the whole text from the server - used when the
        // joined deltas are empty (lost chunks).
        if (tn.fresh && typeof end?.text === 'string' && end.text !== '') {
          assistantMsg.text = end.text;
          tn.fresh = false;
        }
        assistantMsg.documents = answerFiles(end?.documents);
        // A small model may end its turn right after creating a file: the file
        // is the answer then, not an empty one.
        if (tn.fresh && !assistantMsg.documents) {
          emptyAnswer(tn);
          return;
        }
        finishMetrics(tn, end);
        settleTurn(tn, end?.stored);
      },
      onError: (err) => failTurn(tn, err),
    },
  );
  attachUnsub(tn, userMsg.picture ? uploadPicture(tn, userMsg.picture).then(ask) : ask());
}

// A voice utterance goes to the flow engine as one FlowInvoke: audio → STT →
// LLM → TTS, answered with interleaved text and audio chunks.
async function sendVoiceUtterance(wav, sampleRate, text) {
  const conv = ensureActiveConv();
  if (!defaultChatFlow) {
    toast(t('unavailable'), 'error');
    return;
  }
  if (turn) cutTurn(turn);
  const pipeline = audioPipeline;
  if (!(await lastAnswerKnown(conv)) || audioPipeline !== pipeline) {
    if (audioPipeline === pipeline) pipeline?.feedAssistantError();
    return;
  }

  // The user bubble starts as a mic placeholder; the flow's `transcript` chunk
  // (emitted before the first assistant token) replaces it with the STT text.
  const userMsg = text == null
    ? { id: nextMsgId++, role: 'user', text: MIC_PLACEHOLDER, ts: Date.now(), via: 'voice' }
    : null;
  if (userMsg) pushMessage(conv, userMsg);
  if (!background.pending.size) background.undelivered = false;
  const assistantMsg = newAnswer({ via: 'voice', asked: text ?? undefined });
  sentTurns.add(assistantMsg.turnId);
  pushMessage(conv, assistantMsg);

  const tn = beginTurn(conv, assistantMsg, 'voice');
  tn.userMsg = userMsg;
  attachUnsub(tn, ApiBinary.subscribe(
    'flowInvokeRequest',
    {
      // Same flow as text chat; outputAudio switches the TTS block on.
      flowId: defaultChatFlow.id,
      model: '',
      serviceType: 'chat',
      mime: 'audio/wav',
      sampleRate,
      audio: wav,
      text,
      language: conv.audioConfig?.language || lang(),
      sessionId: conv.id,
      turnId: assistantMsg.turnId,
      outputAudio: true,
    },
    {
      onChunk: (body) => {
        if (tn.cancelled) return;
        if (userMsg && body._variant === 'FlowInvokeChunkBody.Transcript') {
          const text = (body.text || '').trim();
          if (!text) return;
          userMsg.text = text;
          faceHandle?.reactToSpeech(text);
          if (!conv.renamed && !conv.title) conv.title = titleFrom(text);
          conv.updatedAt = Date.now();
          saveConversations();
          renderConvList();
          audioView?.render(conv);
        } else if (body._variant === 'FlowInvokeChunkBody.Text') {
          if (!body.delta) return;
          turnDelta(tn);
          assistantMsg.text += body.delta;
          conv.updatedAt = Date.now();
          onStreamTick();
        } else if (body._variant === 'FlowInvokeChunkBody.Audio') {
          audioPipeline?.playAudioChunk(body.bytes, body.mime, body.text, body.sampleRate);
        } else if (body._variant === 'FlowInvokeChunkBody.Run') {
          bindRun(assistantMsg, body.runId);
        }
      },
      onEnd: (end) => {
        if (tn.cancelled) return;
        if (isTransportLoss(end)) {
          interruptTurn(tn);
          return;
        }
        if (end?.error) {
          failTurn(tn, new Error(end.error));
          return;
        }
        // FlowInvokeEnd.text is authoritative: joined deltas can end early while
        // the audio is still playing.
        if (typeof end?.text === 'string' && end.text.length > 0) assistantMsg.text = end.text;
        if (assistantMsg.text === '') {
          emptyAnswer(tn);
          audioPipeline?.finishResponse();
          return;
        }
        finishMetrics(tn, null);
        settleTurn(tn, end?.stored);
        audioPipeline?.finishResponse();
      },
      onError: (err) => failTurn(tn, err),
    },
  ));
}

// What an answer answers: the message before it, or what this screen asked by itself
// (`asked`), which no message shows. null when nobody knows what was said.
function questionOf(conv, answer) {
  if (answer.asked) return { text: answer.asked, asked: true };
  const before = conv.messages[conv.messages.indexOf(answer) - 1];
  return before?.role === 'user' && before.text !== MIC_PLACEHOLDER ? before : null;
}

// Does what the button of an answer offers (ANSWER_ACTIONS). Another answer takes the place of the
// one there, so the transcript never carries two answers to one question.
function onAnswerAction(msg) {
  const conv = activeConv();
  const action = answerAction(conv, msg);
  if (action === 'check') {
    checkAnswer(conv, msg);
    refreshList();
    return;
  }
  if (!action || turn || conn.lost) return;
  if (!defaultChatFlow) {
    toast(t('unavailable'), 'error');
    return;
  }
  const question = questionOf(conv, msg);
  if (action === 'anew') {
    askQuestion(conv, question);
    return;
  }
  const { turnId } = msg;
  beginRepeat(msg);
  // The server has never had the question, so this is still its first execution.
  if (action === 'resend') delete msg.previous;
  msg.turnId = action === 'resend' ? turnId : crypto.randomUUID();
  runTextTurn(conv, question, msg, action === 'resend' ? null : turnId);
  saveConversations();
  refreshList();
  vlist?.scrollToBottom();
}

// Adds a question with its answer to the conversation on screen and sends it. One that the screen
// asks by itself (`asked`) is not shown.
function askQuestion(conv, { text, attachments, picture, asked }) {
  if (!asked) pushMessage(conv, { id: nextMsgId++, role: 'user', text, ts: Date.now(), via: 'text', attachments, picture });
  const answer = newAnswer({ via: 'text', asked: asked ? text : undefined });
  pushMessage(conv, answer);
  runTextTurn(conv, { text, attachments, picture }, answer);
  refreshList();
  vlist?.scrollToBottom();
}

// ---- Sending -------------------------------------------------------------

function ensureActiveConv() {
  const existing = activeConv();
  if (existing) return existing;
  const conv = newConversation();
  conversations.push(conv);
  // The composer stays as it is, so what is in it belongs to the conversation it starts.
  moveDraft(activeConvId, conv.id);
  activeConvId = conv.id;
  saveConversations();
  rebindAgentActivity();
  renderConvList();
  updateMetrics();
  return conv;
}

function currentInputValue() {
  return byId('chat-input')?.value || '';
}

function setInputValue(value) {
  const input = byId('chat-input');
  if (input) input.value = value;
  onInputChange();
}

function onInputChange() {
  currentDraft().text = currentInputValue();
  updateInputCounter();
}

// The unsent message of the conversation on screen. Nothing is kept before it is known whose
// conversation it is.
function currentDraft() {
  return owner ? draftOf(activeConvId) : { text: '', files: [], picture: null };
}

function showDraft() {
  setInputValue(currentDraft().text);
  renderAttachments();
}

async function sendMessage() {
  if (turn || conn.lost || !ownerKnown()) return;
  const text = currentInputValue().trim();
  if (!text) {
    byId('chat-input')?.focus();
    return;
  }
  if (!defaultChatFlow) {
    toast(t('unavailable'), 'error');
    return;
  }
  const { files, picture } = currentDraft();
  // Sent now, the message would go without them.
  if (files.some((file) => file.content === null)) {
    toast(t('attach_reading'), 'info');
    return;
  }
  if (picture && !picture.readers) {
    toast(t('picture_wait'), 'info');
    return;
  }
  if (picture?.readers.refusal) {
    toast(picture.readers.refusal, 'error', ATTACH_TOAST_MS);
    return;
  }
  const conv = ensureActiveConv();
  if (checks.has(conv.messages.at(-1))) {
    if (queuedConv === conv) return;
    queuedConv = conv;
    const known = await lastAnswerKnown(conv);
    if (queuedConv === conv) queuedConv = null;
    // The message waited in the composer, so it goes as it is there now.
    if (known) sendMessage();
    return;
  }
  if (!conv.renamed && !conv.title && conv.messages.length === 0) {
    conv.title = titleFrom(text);
  }
  forgetDraft(conv.id);
  showDraft();
  const { readers, ...sentWith } = picture ?? {};
  askQuestion(conv, { text, attachments: files.length ? files : undefined, picture: picture ? sentWith : undefined });
  renderConvList();
}

// One button is both Send and Stop: while a turn runs it stops it. While an
// agent waits on a question it is the Answer button, as in Code Studio.
function setSendMode(generating) {
  const btn = byId('chat-send');
  if (!btn) return;
  btn.dataset.generating = String(generating);
  if (pendingAsk) {
    const label = I18n.t('agent_activity.answer');
    btn.setAttribute('icon', 'check');
    btn.setAttribute('label', label);
    btn.setAttribute('aria-label', label);
    btn.setAttribute('title', label);
    return;
  }
  // An empty label re-renders the icon-only button; removing the attribute
  // would leave the Answer text in place.
  btn.setAttribute('label', '');
  btn.setAttribute('icon', generating ? 'stop' : 'send');
  const label = t(generating ? 'stop' : 'send');
  btn.setAttribute('aria-label', label);
  btn.setAttribute('title', label);
}

// The composer turns into the answer of a waiting question and back.
function onQuestionChange(pending) {
  pendingAsk = pending;
  const input = byId('chat-input');
  const placeholder = !pending
    ? t('placeholder')
    : I18n.t(pending.choices.length ? 'agent_activity.question_placeholder_choices' : 'agent_activity.question_placeholder');
  input?.setAttribute('placeholder', placeholder);
  byId('chat-composer')?.classList.toggle('asking', !!pending);
  setSendMode(!!turn);
  if (pending) input?.focus();
}

function answerQuestion() {
  const text = currentInputValue().trim();
  if (!text) {
    byId('chat-input')?.focus();
    return;
  }
  if (byId('chat-agent-activity')?.answerQuestion(text)) setInputValue('');
}

function onSendClick() {
  if (pendingAsk) answerQuestion();
  else if (turn) stopTurn();
  else sendMessage();
}

function updateInputCounter() {
  const counter = byId('chat-input-counter');
  if (!counter) return;
  const len = currentInputValue().length;
  counter.textContent = t('counter', { len, max: MAX_INPUT_CHARS });
  counter.classList.toggle('warn', len > MAX_INPUT_CHARS * 0.75);
}

// ---- Attachments ---------------------------------------------------------

function renderAttachments() {
  const host = byId('chat-attachments');
  if (!host) return;
  const { files, picture } = currentDraft();
  host.innerHTML = files.map((file, place) => fileChip(file.name, place)).join('');
  if (picture) host.prepend(composerPicture(picture));
}

// Puts a picture into the message being written, and finds out who can answer about it before it is
// sent: the model of the conversation, or another one the person may ask.
async function attachPicture(file) {
  const draft = currentDraft();
  const opened = addPicture(draft, file);
  const { picture } = draft;
  renderAttachments();
  try {
    if (!(await opened)) return;
    renderAttachments();
    renderConvList();
    picture.readers = await pictureReaders({ flowId: defaultChatFlow?.id });
    picture.model = picture.readers.reads ? '' : picture.readers.models[0] ?? '';
  } catch (err) {
    if (!(err instanceof PictureRefused)) {
      if (draft.picture !== picture) return;
      console.warn('[chat] cannot tell which model reads the picture:', err?.message);
      draft.picture = null;
    }
    toast(err instanceof PictureRefused ? err.message : t('picture_unknown'), 'error', ATTACH_TOAST_MS);
    renderConvList();
  }
  renderAttachments();
}

// A file goes to the message it was picked for, whichever conversation is on screen once it is read.
function onFilesPicked(picked) {
  const files = Array.from(picked ?? []).filter((file) => !isPictureFile(file));
  const pictures = Array.from(picked ?? []).filter(isPictureFile);
  byId('chat-attach')?.clear();
  if (!files.length && !pictures.length) return;
  if (!ownerKnown()) return;
  if (pictures.length) attachPicture(pictures[0]);
  if (pictures.length > 1) toast(t('picture_one'), 'info', ATTACH_TOAST_MS);
  const draft = currentDraft();
  const told = new Set();
  for (const file of files) {
    addFile(draft, file).then((refused) => {
      if (!refused) return;
      const reason = t(`attach_${refused}`, { ...ATTACH_LIMITS, name: file.name });
      if (!told.has(reason)) toast(reason, 'error', ATTACH_TOAST_MS);
      told.add(reason);
      renderAttachments();
      renderConvList();
    });
  }
  renderAttachments();
}

function onFileRemoved({ target }) {
  const byKeyboard = !!target.querySelector(':focus-visible');
  const place = Number(target.closest('[data-file]')?.dataset.file ?? 0);
  if (target.localName === 'tf-picture') currentDraft().picture = null;
  else currentDraft().files.splice(place, 1);
  renderAttachments();
  if (!byKeyboard) return;
  // The button that had the focus is gone; the next one takes it over, or the one that adds files.
  const left = byId('chat-attachments').querySelectorAll('.tf-chip__remove');
  (left[Math.min(place, left.length - 1)] ?? byId('chat-attach').querySelector('[role="button"]')).focus();
}

// The bytes of a sent file, or null when the conversation holds only its text. Older builds read a
// file leniently: the mark of the encoding was dropped and what was not UTF-8 became U+FFFD.
function sentBytes({ content, size, exact }) {
  const bytes = new TextEncoder().encode(content);
  return bytes.length === size && (exact || !content.includes('\uFFFD')) ? bytes : null;
}

// Shows what was sent with a question. It is read from the conversation of the reader in this
// browser and nothing is asked for: the catalogue knows the same bytes without their name.
function showFile(msg, place) {
  closeFile();
  const file = msg.attachments[place];
  const bytes = sentBytes(file);
  const view = document.createElement('div');
  view.className = 'chat-file-view';
  view.tabIndex = 0;
  view.setAttribute('role', 'region');
  view.setAttribute('aria-label', file.name);
  view.innerHTML = '<h3></h3><p></p><pre></pre>';
  view.querySelector('h3').textContent = file.name;
  view.querySelector('p').textContent = [file.size && formatSize(file.size, lang()), bytes ? '' : t('file_text_only')].filter(Boolean).join(' · ');
  view.querySelector('pre').textContent = file.content;
  TfWindow.open({
    title: t('file_title'),
    icon: 'file',
    width: 760,
    modal: true,
    body: view,
    footer: `
      <tf-button variant="secondary" data-action="close">${escapeHtml(I18n.t('common.close'))}</tf-button>
      ${bytes ? `<tf-button variant="primary" icon="download" data-download>${escapeHtml(t('doc_download'))}</tf-button>` : ''}`,
  });
  fileWindow = view.closest('tf-window');
  fileWindow.querySelector('[data-download]')?.addEventListener('click', () => downloadBytes(file.name, bytes));
  // Closed by the reader, and not by `closeFile`. The window gives the focus back in a microtask.
  fileWindow.addEventListener('closing', () => queueMicrotask(() => returnToFile(msg, place)));
}

// The list may have drawn its rows again under the window, elsewhere and as other elements: a new
// width does that. The focus the window could give to nobody goes to the name of the same file,
// and the name is brought into sight.
function returnToFile(msg, place) {
  const list = byId('chat-body');
  if (!list || !activeConv()?.messages.includes(msg)) return;
  const name = () => list.querySelector(`.chat-msg[data-msg-id="${msg.id}"] [data-act="file"][data-file="${place}"]`);
  const active = document.activeElement;
  if (active !== document.body && active !== name()) return;
  const frame = list.getBoundingClientRect();
  const seen = name()?.getBoundingClientRect();
  if (!seen || seen.top < frame.top || seen.bottom > frame.bottom) vlist?.scrollToIndex(vlist.items.indexOf(msg));
  name()?.focus();
}

// Taken off at once, without the closing animation, which would keep the text in front of whoever
// comes next.
function closeFile() {
  fileWindow?.remove();
  fileWindow = null;
}

// ---- Click delegation inside messages ------------------------------------

function onBodyClick(e) {
  const copyCode = e.target.closest('.copy-btn');
  if (copyCode) {
    let plain = '';
    try { plain = decodeURIComponent(escape(atob(copyCode.dataset.code || ''))); } catch { plain = ''; }
    if (plain) copyText(plain);
    return;
  }
  const suggest = e.target.closest('[data-suggest]');
  if (suggest) {
    onSuggestion(suggest.dataset.suggest);
    return;
  }
  const act = e.target.closest('[data-act]');
  if (!act) return;
  const msgId = Number(act.closest('.chat-msg')?.dataset.msgId);
  const msg = activeConv()?.messages.find((m) => m.id === msgId);
  if (!msg) return;
  if (act.dataset.act === 'doc-download' || act.dataset.act === 'doc-open') {
    const doc = msg.documents?.[Number(act.dataset.doc)];
    if (!doc) return;
    const run = act.dataset.act === 'doc-open' ? openGeneratedPdf : downloadGenerated;
    run(doc).catch((err) => toast(t('doc_failed', { message: err.message }), 'error'));
    return;
  }
  if (act.dataset.act === 'file') showFile(msg, Number(act.dataset.file));
  else if (act.dataset.act === 'picture-again') {
    attachPicture(originalOf(msg.picture.id));
    byId('chat-input')?.focus();
  } else if (act.dataset.act === 'open-run') Router.navigate('events', { run: act.dataset.run });
  else if (act.dataset.act === 'copy') copyText(shownText(msg));
  else if (act.dataset.act in ANSWER_ACTIONS) {
    // The button goes with the state it belongs to; whoever pressed a key on it goes on below.
    if (act.querySelector(':focus-visible')) byId('chat-input')?.focus();
    onAnswerAction(msg);
  }
}

function copyText(text) {
  const done = () => toast(t('copied'), 'info');
  const fail = () => toast(t('copy_failed'), 'error');
  if (!navigator.clipboard?.writeText) { fail(); return; }
  navigator.clipboard.writeText(text).then(done, fail);
}

function onSuggestion(id) {
  if (id === 'voice') {
    switchMode('audio');
    return;
  }
  setInputValue(t(`sug_${id}_text`));
  byId('chat-input')?.focus();
}

// ---- Conversation actions ------------------------------------------------

function pruneEmptyConversations(exceptId) {
  const before = conversations.length;
  conversations = conversations.filter((c) => c.id === exceptId || c.messages.length > 0 || c.renamed || hasDraft(c.id));
  if (conversations.length !== before) saveConversations();
}

function startNewConversation() {
  if (!ownerKnown()) return;
  // What was written before there was any conversation becomes one, to wait in.
  const current = hasDraft(activeConvId) ? ensureActiveConv() : activeConv();
  // An empty conversation already is a new one.
  if (current && current.messages.length === 0 && current.mode === 'text' && !hasDraft(current.id)) {
    byId('chat-input')?.focus();
    closeDrawer();
    return;
  }
  const conv = newConversation();
  conversations.push(conv);
  // Leaving the screen must not lose the conversation a draft waits in.
  saveConversations();
  activateConversation(conv.id);
  byId('chat-input')?.focus();
}

function selectConversation(id) {
  if (id === activeConvId) {
    closeDrawer();
    return;
  }
  activateConversation(id);
}

function activateConversation(id) {
  if (turn) stopTurn();
  stopAudioPipeline();
  if (!hasDraft(activeConvId)) forgetDraft(activeConvId);
  activeConvId = id;
  pruneEmptyConversations(id);
  rebindAgentActivity();
  showDraft();
  renderConvList();
  applyMode(activeConv());
  updateMetrics();
  closeDrawer();
  reviewAnswers();
}

async function renameConversation(id) {
  const conv = conversations.find((c) => c.id === id);
  if (!conv) return;
  const body = document.createElement('div');
  body.innerHTML = `<tf-input id="chat-rename-input" maxlength="120" aria-label="${escapeHtml(t('rename_label'))}" label="${escapeHtml(t('rename_label'))}"></tf-input>`;
  const input = body.querySelector('tf-input');
  input.setAttribute('value', conv.title || '');
  body.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.isComposing) {
      e.preventDefault();
      byId('chat-rename-save').click();
    }
  });
  const closed = TfWindow.open({
    title: t('rename_title'),
    icon: 'edit',
    width: 420,
    modal: true,
    buttons: 'close',
    body,
    footer: `
      <tf-button variant="secondary" data-action="cancel">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="primary" data-action="save" id="chat-rename-save">${escapeHtml(t('rename_save'))}</tf-button>`,
  });
  requestAnimationFrame(() => input.focus?.());
  const { action } = await closed;
  if (action !== 'save') return;
  const next = String(input.value || '').trim().slice(0, 120);
  if (!next || next === conv.title) return;
  conv.title = next;
  conv.renamed = true;
  saveConversations();
  renderConvList();
}

async function deleteConversation(id) {
  const conv = conversations.find((c) => c.id === id);
  if (!conv) return;
  const ok = await TfWindow.confirm({
    title: t('delete_title'),
    message: t('delete_message', { title: convTitle(conv) }),
    confirmLabel: t('delete_confirm'),
    cancelLabel: I18n.t('common.cancel'),
    danger: true,
  });
  if (!ok) return;
  const wasActive = id === activeConvId;
  if (wasActive) {
    if (turn) stopTurn();
    stopAudioPipeline();
  }
  conversations = conversations.filter((c) => c.id !== id);
  metricsByConv.delete(id);
  forgetDraft(id);
  if (wasActive) {
    activeConvId = [...conversations].sort((a, b) => b.updatedAt - a.updatedAt)[0]?.id || null;
    rebindAgentActivity();
    showDraft();
  }
  saveConversations();
  renderConvList();
  if (wasActive) {
    applyMode(activeConv());
    updateMetrics();
    reviewAnswers();
  }
  toast(t('delete_done'), 'info');
}

function onConvMenuAction(action) {
  const id = menuConvId;
  if (!id) return;
  if (action === 'rename') renameConversation(id);
  else if (action === 'delete') deleteConversation(id);
}

function onConvListClick(e) {
  const more = e.target.closest('[data-conv-more]');
  if (more) {
    e.stopPropagation();
    const menu = byId('chat-conv-menu');
    const id = more.dataset.convMore;
    if (menuConvId === id && menu.hasAttribute('open')) {
      menu.close();
      return;
    }
    menuConvId = id;
    menu.anchor = more;
    menu.open();
    // A keyboard activation synthesizes a click with no pointer: focus has to
    // enter the menu for the arrows to work.
    if (e.detail === 0) menu.focusFirst();
    return;
  }
  const item = e.target.closest('.conv-item');
  if (item) selectConversation(item.dataset.convId);
}

function onConvListKey(e) {
  if (e.key !== 'Enter' && e.key !== ' ') return;
  const item = e.target.closest?.('.conv-item');
  if (!item || e.target !== item) return;
  e.preventDefault();
  selectConversation(item.dataset.convId);
}

// ---- Audio mode ----------------------------------------------------------

function switchMode(target) {
  if (!ownerKnown()) {
    syncModeSwitch('text');
    return;
  }
  const conv = ensureActiveConv();
  if (conv.mode === target) {
    syncModeSwitch(target);
    return;
  }
  if (target === 'audio' && !defaultChatFlow) {
    toast(t('unavailable'), 'error');
    syncModeSwitch(conv.mode);
    return;
  }
  if (turn) stopTurn();
  conv.mode = target;
  conv.updatedAt = Date.now();
  saveConversations();
  applyMode(conv);
  renderConvList();
}

function syncModeSwitch(mode) {
  const sw = byId('chat-mode');
  if (sw && sw.value !== mode) sw.value = mode;
}

// Swaps the body between the text view and the audio stage for the conversation.
function applyMode(conv) {
  closeFile();
  const body = byId('chat-body');
  const col = byId('chat-col');
  if (!body || !col) return;
  const mode = conv?.mode || 'text';
  const activity = byId('chat-agent-activity');
  if (activity) activity.variant = mode === 'audio' ? 'chat-audio' : 'chat';
  col.classList.toggle('is-audio', mode === 'audio');
  body.classList.toggle('audio-mode', mode === 'audio');
  syncModeSwitch(mode);
  destroyList();
  destroyAudioView();
  if (mode === 'audio') {
    body.innerHTML = '';
    audioView = createAudioView(body, {
      onExit: () => switchMode('text'),
      onMic: onDockMic,
      onPause: onDockPause,
      onVolume: onDockVolume,
    });
    faceHandle = FaceBackground.embed(audioView.faceHost, { fullscreen: true, track: 'pointer', portrait: assistantPortrait });
    faceHandle.setMode('idle');
    audioUi = { state: 'idle', text: '' };
    audioView.render(conv);
    syncAudioView();
  } else {
    stopAudioPipeline();
    mountBody();
  }
}

function destroyAudioView() {
  if (faceHandle) { faceHandle.destroy(); faceHandle = null; }
  if (audioView) { audioView.destroy(); audioView = null; }
}

// Pushes the pipeline/link state to the stage: pill, dock and header chip.
function syncAudioView() {
  if (!audioView) return;
  audioView.setState(audioUi.state, audioUi.text);
  audioView.setChip(audioPipeline ? 'live' : 'idle');
  audioView.setDock({
    started: !!audioPipeline,
    muted: !!audioPipeline?.isMuted(),
    speakerMuted: !!audioPipeline?.speakerMuted,
  });
}

function setAudioUi(state, text = '') {
  audioUi = { state, text };
  syncAudioView();
}

async function onDockMic() {
  if (!audioPipeline) {
    await startAudioPipeline();
    return;
  }
  audioPipeline.mute(!audioPipeline.isMuted());
  syncAudioView();
}

function onDockPause() {
  if (!audioPipeline) return;
  // Cuts what is being said or generated; the pipeline keeps listening.
  if (turn) stopTurn();
  audioPipeline.abort();
}

function onDockVolume() {
  if (!audioPipeline) return;
  const muted = audioPipeline.toggleSpeaker();
  if (muted) toast(t('audio_speaker_muted'), 'info');
  syncAudioView();
}

async function startAudioPipeline() {
  audioErrorToasted = false;
  if (audioPipeline) return;
  const conv = activeConv();
  if (!conv || conv.mode !== 'audio' || !faceHandle) return;
  if (!defaultChatFlow) {
    toast(t('unavailable'), 'error');
    return;
  }
  // The transcription language follows the interface language.
  conv.audioConfig.language = lang();
  let pipeline;
  try {
    pipeline = new AudioPipeline({
      conv,
      faceHandle,
      i18n: I18n,
      onUtteranceAudio: (wav, sampleRate) => {
        if (!wav || wav.length === 0) {
          toast(t('audio_empty_transcript'), 'info');
          return;
        }
        sendVoiceUtterance(wav, sampleRate);
      },
      onStateChange: (state) => {
        if (state === 'listening') queueMicrotask(presentBackgroundResults);
        const map = { idle: 'idle', listening: 'listen', transcribing: 'think', thinking: 'think', speaking: 'speak' };
        const ui = map[state] || 'idle';
        if (ui !== 'speak') audioView?.stopSpeech();
        setAudioUi(ui, state === 'transcribing' ? t('audio_state_transcribing') : '');
      },
      onVadChange: (active) => {
        audioView?.setUserSpeaking(active);
        if (!active) queueMicrotask(presentBackgroundResults);
      },
      onPlaybackChunk: (info) => {
        faceHandle?.reactToSpeech(info.text, true, info.startsInMs);
        const c = activeConv();
        const last = c?.messages[c.messages.length - 1];
        if (last?.role === 'assistant') audioView?.playChunk(info, last);
      },
      onError: (err) => {
        console.warn('[audio]', err);
        notifyAudioError();
      },
      bargeInAbort: () => {
        // The pipeline cut the TTS because the user started talking: the
        // generation behind it has to stop too.
        if (turn) stopTurn();
      },
    });
    audioPipeline = pipeline;
    await pipeline.start();
    if (audioPipeline !== pipeline) return;
    audioPipeline.setSuspended(conn.lost);
    setAudioUi('listen');
  } catch (err) {
    if (pipeline && audioPipeline !== pipeline) return;
    pipeline?.stop();
    audioPipeline = null;
    syncAudioView();
    console.warn('[audio] microphone start', err);
    const reason = {
      NotAllowedError: 'audio_mic_denied',
      NotFoundError: 'audio_no_mic',
      SecurityError: 'audio_mic_secure',
      MicUnavailable: 'audio_mic_unavailable',
      NotSupportedError: 'audio_mic_processor',
      WorkletLoadError: 'audio_mic_load',
      NotReadableError: 'audio_mic_busy',
    }[err?.name];
    toast(reason ? t(reason) : t('audio_mic_start') + ' (' + (err?.name || 'Error') + ')', 'error');
  }
}

// A failing decoder reports once per chunk; one toast per session is enough,
// and the browser's own wording (English, names internals) stays in the console.
let audioErrorToasted = false;
function notifyAudioError() {
  if (audioErrorToasted) return;
  audioErrorToasted = true;
  toast(t('audio_error'), 'error');
}

function stopAudioPipeline() {
  if (!audioPipeline) return;
  try { audioPipeline.stop(); } catch { /* ignore */ }
  audioPipeline = null;
  audioUi = { state: 'idle', text: '' };
  syncAudioView();
}

// ---- Agent activity ------------------------------------------------------

// (Re)subscribe the agent-activity widget to the active conversation's session
// scope: the server mirrors the events of every run this user starts under that
// conversation id (questions, permission requests) to the user's own session key.
function rebindAgentActivity() {
  if (agentActivityTeardown) { agentActivityTeardown(); agentActivityTeardown = null; }
  const widget = byId('chat-agent-activity');
  if (widget?.clearRuns) widget.clearRuns();
  if (!widget || !activeConvId) return;
  background = { pending: new Set(), spawnTurn: null, undelivered: false };
  const followed = activeConvId;
  agentActivityTeardown = attachAgentActivity(widget, activeConvId, {
    // Mirror the live step into the answer still streaming, so a slow local
    // model shows "narzędzie · search_web" instead of an empty bubble. A new
    // iteration is the model thinking again; its number says nothing to a reader.
    onStatus: (status, event) => {
      const streamingMsg = activeConv()?.messages?.find((m) => m.streaming);
      const text = event.kind === 'iteration_started' ? activityLabels().thinking : status;
      if (!streamingMsg || streamingMsg.status === text) return;
      streamingMsg.status = text;
      onStreamTick();
    },
    onEvent: (event) => {
      if (followed !== activeConvId) return;
      if (event.kind === 'tools_unavailable') {
        if (!markWithoutTools(activeConv().messages)) return;
        saveConversations();
        onStreamTick();
        return;
      }
      followBackgroundRun(event);
    },
  });
}

// ---- Delegated runs ------------------------------------------------------

// The delegated runs of the active conversation still working, the turn that
// started them, and whether a result arrived that no turn has read yet.
let background = { pending: new Set(), spawnTurn: null, undelivered: false };

// A delegated run outlives the turn that started it, so the conversation goes
// on while it works. The server puts its result in the conversation's mailbox,
// which the next turn reads; a result that arrives while the turn that asked
// for it is still running was collected by that turn itself.
function followBackgroundRun(event) {
  if (event.kind === 'mailbox_ready') {
    background.undelivered = true;
    presentBackgroundResults();
    return;
  }
  if (event.kind === 'child_spawned' && event.runId) {
    background.pending.add(event.runId);
    background.spawnTurn = turn;
    // What the model wrote before it delegated was its plan ("I will hand
    // this to..."); what it writes next says what was started, and takes the
    // plan's place. With nothing written next, the plan stays as the answer.
    if (turn) turn.delegated = true;
    return;
  }
  if (event.kind !== 'child_finished' || !event.runId) return;
  // A reconnect can lose the spawn event while the worker is still running.
  const tracked = background.pending.delete(event.runId);
  const collected = turn !== null && tracked && turn === background.spawnTurn;
  if (event.status === 'completed' && !collected) background.undelivered = true;
  presentBackgroundResults();
}

// Once the last delegated run is done and no answer is being written, the
// agent gets a turn of its own to present what came back.
function presentBackgroundResults() {
  if (!background.undelivered || background.pending.size > 0 || turn || conn.lost) return;
  const conv = activeConv();
  if (!conv || !defaultChatFlow) return;
  // It is presented once the last answer is known (answerChanged).
  if (['asking', 'running'].includes(conv.messages.at(-1)?.check)) return;
  if (conv.mode === 'audio') {
    if (!audioPipeline?.beginBackgroundResponse()) return;
    sendVoiceUtterance(null, null, t('background_results_prompt'));
    return;
  }
  if (conv.mode !== 'text') return;
  background.undelivered = false;
  askQuestion(conv, { text: t('background_results_prompt'), asked: true });
}

// ---- Screen --------------------------------------------------------------

function modeOption(value, icon) {
  return `<option value="${value}" icon="${icon}">${escapeHtml(t(`mode_${value}`))}</option>`;
}

const ChatScreen = {
  get title() { return t('title'); },

  render() {
    return `
      <div class="chat-root" id="chat-root">
        <tf-menu id="chat-conv-menu" placement="bottom-end">
          <tf-menu-item action="rename" icon="edit">${escapeHtml(t('menu_rename'))}</tf-menu-item>
          <tf-menu-item action="delete" icon="trash" danger>${escapeHtml(t('menu_delete'))}</tf-menu-item>
        </tf-menu>
        <div class="chat-cq">
          <div class="chat-shell" id="chat-shell">
            <aside class="conv-panel" aria-label="${escapeHtml(t('conv_aria'))}">
              <div class="conv-top">
                <tf-button variant="primary" size="sm" icon="plus" id="chat-new">${escapeHtml(t('new_conversation'))}</tf-button>
                <tf-searchbox id="chat-search" size="sm" placeholder="${escapeHtml(t('search_placeholder'))}" debounce="200"></tf-searchbox>
              </div>
              <div class="conv-list" id="chat-conv-list"></div>
              <div class="conv-foot" id="chat-conv-foot"></div>
            </aside>
            <div class="conv-scrim" id="chat-scrim"></div>
            <section class="chat-col" id="chat-col">
              <header class="chat-top">
                <tf-tooltip block align="start" side="bottom" delay="120">
                  <div class="chat-metric is-decode" id="chat-decode" tabindex="0">
                    <div class="chat-metric__k">${sprite('gauge')}<span>${escapeHtml(t('metric_decode'))}</span><span class="lbl-full"> · ${escapeHtml(t('metric_scope'))}</span><span class="chat-metric__info">${sprite('info')}</span></div>
                    <div class="chat-metric__v"><b id="m-cur">-</b><small>${escapeHtml(t('perf_decode'))}</small></div>
                    <div class="chat-metric__sub" id="m-sub"></div>
                    <svg class="chat-metric__spark" id="m-spark" viewBox="0 0 64 22" aria-hidden="true"></svg>
                  </div>
                  <div slot="content" class="chat-tip" id="m-tip"></div>
                </tf-tooltip>
                <div class="chat-metric" id="chat-ttft" tabindex="0" title="${escapeHtml(t('metric_ttft_hint'))}">
                  <div class="chat-metric__k">${escapeHtml(t('perf_ttft'))}</div>
                  <div class="chat-metric__v"><b id="m-ttft">-</b><small id="m-ttft-unit" hidden>ms</small></div>
                </div>
                <div class="top-actions">
                  <tf-segmented id="chat-mode" size="md" value="text" aria-label="${escapeHtml(t('mode_aria'))}">
                    ${modeOption('text', 'message')}${modeOption('audio', 'mic')}
                  </tf-segmented>
                </div>
              </header>
              <div class="chat-body" id="chat-body"></div>
              <tf-button class="chat-new-pill" id="chat-new-pill" variant="secondary" icon="chevron-down">${escapeHtml(t('new_messages'))}</tf-button>
              <div class="chat-composer-wrap" id="chat-composer-wrap">
                <div class="chat-activity"><tf-agent-activity id="chat-agent-activity" variant="chat" background-only answer-in="host"></tf-agent-activity></div>
                <div class="chat-attachments" id="chat-attachments"></div>
                <div class="chat-composer" id="chat-composer">
                  <tf-file-input id="chat-attach" variant="icon" icon="paperclip" multiple accept="${ATTACH_ACCEPT}"
                    label="${escapeHtml(`${t('attach')}. ${t('attach_hint', ATTACH_LIMITS)}`)}"></tf-file-input>
                  <tf-textarea id="chat-input" autogrow rows="1" maxlength="${MAX_INPUT_CHARS}"
                    aria-label="${escapeHtml(t('placeholder'))}" placeholder="${escapeHtml(t('placeholder'))}"></tf-textarea>
                  <tf-button variant="primary" size="sm" icon="send" id="chat-send" aria-label="${escapeHtml(t('send'))}" title="${escapeHtml(t('send'))}"></tf-button>
                </div>
                <div class="chat-attach-hint">${sprite('paperclip')}<span>${escapeHtml(t('attach_hint', ATTACH_LIMITS))}</span></div>
                <div class="chat-hints" id="chat-hints">
                  <tf-button class="conv-opener" id="chat-conv-open" variant="ghost" size="sm" icon="message"
                    aria-label="${escapeHtml(t('conv_open'))}" title="${escapeHtml(t('conv_open'))}">${escapeHtml(t('conv_open'))}</tf-button>
                  <span><kbd>Enter</kbd> ${escapeHtml(t('hint_send'))}</span>
                  <span><kbd>Shift</kbd>+<kbd>Enter</kbd> ${escapeHtml(t('hint_newline'))}</span>
                  <span class="spacer"></span>
                  <span class="counter" id="chat-input-counter"></span>
                </div>
              </div>
            </section>
          </div>
        </div>
      </div>
    `;
  },

  async mount() {
    closeHistory();
    // Leaving the screen, or a session that ends, while it loads: what is still
    // awaited belongs to someone who is no longer looking at it.
    offSession = ApiBinary.onSessionChange(onSessionChange);
    if (!(await openHistory())) return;
    const check = ownerCheck;

    // Chat runs on ONE flow - the seeded Default Chat. Resolve it by its stable
    // id; the `isDefault` flag is the fallback for an installation whose admin
    // moved the default onto another flow.
    try {
      const flows = (await ApiBinary.list('flowListRequest', { arrayKey: 'flows' })) || [];
      defaultChatFlow = flows.find((f) => String(f.id) === DEFAULT_CHAT_FLOW_ID)
        || flows.find((f) => f.isDefault)
        || null;
    } catch {
      defaultChatFlow = null;
    }
    if (!defaultChatFlow) toast(t('unavailable'), 'error');

    assistantPortrait = null;
    try {
      const preferences = await ApiBinary.one('mePreferencesGetRequest');
      if (preferences.assistant === 'doris') {
        assistantPortrait = await import('/js/data/doris.js');
      }
    } catch (error) {
      toast(error.message, 'error');
    }

    if (check !== ownerCheck) return;

    conn = { lost: !ApiBinary.isConnected() };
    renderConvList();
    applyMode(activeConv());
    // Somebody may have begun to write while the screen was loading.
    currentDraft().text = [currentDraft().text, currentInputValue()].filter(Boolean).join('\n');
    showDraft();
    updateMetrics();
    setSendMode(false);

    byId('chat-mode')?.addEventListener('change', (e) => switchMode(e.detail?.value === 'audio' ? 'audio' : 'text'));

    // Esc closes the conversation drawer first, then returns audio mode to text -
    // the keyboard way out for anyone who does not find the end-call button.
    escKeyHandler = (e) => {
      // An Escape an open menu (or a field) already took is not for the screen.
      if (e.key !== 'Escape' || e.defaultPrevented || document.querySelector('tf-window')) return;
      if (byId('chat-shell')?.classList.contains('conv-open')) closeDrawer();
      else if (activeConv()?.mode === 'audio') switchMode('text');
    };
    document.addEventListener('keydown', escKeyHandler);

    // A reload does not wait for the throttled save of the answer being streamed.
    pageHideHandler = () => { if (turn) saveConversations(); };
    window.addEventListener('pagehide', pageHideHandler);

    // Push-to-talk - Space in audio mode (outside text fields) overrides the VAD:
    // held = speech, released = end of utterance. Helps in noisy rooms where the
    // adaptive threshold fails.
    spaceKeydownHandler = (e) => {
      if (e.key !== ' ' && e.code !== 'Space') return;
      if (activeConv()?.mode !== 'audio') return;
      const tgt = e.target;
      if (tgt && (tgt.tagName === 'INPUT' || tgt.tagName === 'TEXTAREA' || tgt.isContentEditable)) return;
      if (spaceHeld) return;
      spaceHeld = true;
      audioPipeline?.pushToTalkStart();
      e.preventDefault();
    };
    spaceKeyupHandler = (e) => {
      if (e.key !== ' ' && e.code !== 'Space') return;
      if (!spaceHeld) return;
      spaceHeld = false;
      if (audioPipeline && activeConv()?.mode === 'audio') audioPipeline.pushToTalkEnd();
    };
    document.addEventListener('keydown', spaceKeydownHandler);
    document.addEventListener('keyup', spaceKeyupHandler);

    byId('chat-search')?.addEventListener('search', (e) => {
      searchFilter = e.detail.value || '';
      renderConvList();
    });
    byId('chat-new')?.addEventListener('click', startNewConversation);
    const list = byId('chat-conv-list');
    list?.addEventListener('click', onConvListClick);
    list?.addEventListener('keydown', onConvListKey);
    byId('chat-conv-menu')?.addEventListener('action', (e) => onConvMenuAction(e.detail?.action));
    byId('chat-conv-open')?.addEventListener('click', () => byId('chat-shell')?.classList.add('conv-open'));
    byId('chat-scrim')?.addEventListener('click', closeDrawer);

    byId('chat-new-pill')?.addEventListener('click', () => {
      showNewPill(false);
      vlist?.scrollToBottom();
    });

    byId('chat-send')?.addEventListener('click', onSendClick);
    byId('chat-agent-activity')?.addEventListener('question-change', (e) => onQuestionChange(e.detail));
    byId('chat-attach')?.addEventListener('change', (e) => onFilesPicked(e.detail?.files));
    // A chip's `remove` does not bubble, so it is met on the way down.
    byId('chat-attachments')?.addEventListener('remove', onFileRemoved, true);

    // Composer keymap: bare Enter sends, Shift/Alt+Enter inserts a newline,
    // Cmd/Ctrl+Enter is kept as a power-user alias. IME composition passes
    // through so CJK input does not send mid-compose.
    byId('chat-input')?.addEventListener('tf-keydown', (e) => {
      const { key, shiftKey, altKey, original } = e.detail;
      if (original?.isComposing || key !== 'Enter' || shiftKey || altKey) return;
      original?.preventDefault();
      // Enter still held after it pressed "New messages", which handed the focus over to here.
      if (original?.repeat) return;
      if (pendingAsk) answerQuestion();
      else sendMessage();
    });
    byId('chat-input')?.addEventListener('input', onInputChange);

    const body = byId('chat-body');
    body?.addEventListener('click', onBodyClick);
    if (body && typeof ResizeObserver !== 'undefined') {
      bodyResizeObserver = new ResizeObserver(() => remountIfWidthChanged());
      bodyResizeObserver.observe(body);
    }

    offLifecycle = ApiBinary.onLifecycle(onLifecycle);
    rebindAgentActivity();
    reviewAnswers();
  },

  async unmount() {
    ownerCheck += 1;
    if (offSession) { offSession(); offSession = null; }
    closeHistory();
    if (pageHideHandler) { window.removeEventListener('pagehide', pageHideHandler); pageHideHandler = null; }
    if (agentActivityTeardown) { agentActivityTeardown(); agentActivityTeardown = null; }
    destroyList();
    destroyAudioView();
    if (offLifecycle) { offLifecycle(); offLifecycle = null; }
    if (bodyResizeObserver) { bodyResizeObserver.disconnect(); bodyResizeObserver = null; }
    if (escKeyHandler) { document.removeEventListener('keydown', escKeyHandler); escKeyHandler = null; }
    if (spaceKeydownHandler) { document.removeEventListener('keydown', spaceKeydownHandler); spaceKeydownHandler = null; }
    if (spaceKeyupHandler) { document.removeEventListener('keyup', spaceKeyupHandler); spaceKeyupHandler = null; }
  },
};

export default ChatScreen;
