// =============================================================================
// File: lib/tools-note.js - Tells the reader of a chat that the model answers
//   without tools. Shared by Chat and the project chat, so both say it the same.
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-chip.js';

// Marks the newest answer of `messages` as given without tools and returns it.
// The run event travels beside the answer and may arrive after its last token,
// so the newest answer is meant, not the one still streaming.
export function markWithoutTools(messages) {
  const answers = messages.filter((m) => m.role === 'assistant');
  const answer = answers.at(-1);
  if (!answer) return null;
  // The whole explanation is needed once; a row of answers from the same model
  // repeats only the short label.
  answer.withoutTools = answers.at(-2)?.withoutTools ? 'again' : 'first';
  return answer;
}

export function withoutToolsNote(msg) {
  if (!msg.withoutTools) return '';
  if (msg.withoutTools === 'again') {
    return `<div class="chat-msg__note"><tf-chip tag variant="outline" status="neutral">${escapeHtml(I18n.t('chat.tools_off_short'))}</tf-chip></div>`;
  }
  return `<div class="chat-msg__note"><tf-alert tone="info" title="${escapeHtml(I18n.t('chat.tools_off_title'))}" message="${escapeHtml(I18n.t('chat.tools_off_text'))}"></tf-alert></div>`;
}
