// ===== File: modules/chat-picture.js - how Chat shows a picture: in the message being written and in a sent one =====

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { T as pictureText } from '/js/lib/picture.js';
import '/js/components/tf-picture.js';
import '/js/components/tf-select.js';
import '/js/components/tf-spinner.js';

const t = (key, vars) => I18n.t(`chat.${key}`, vars);

// The most a picture takes of a conversation.
const WIDTH_PX = 280;
const HEIGHT_PX = 320;
// The gap under a picture, and the line that says it was used.
const AROUND_PX = 6 + 34;

// A drawing in SVG is text, and goes with the files. What the file really is shows when it is opened.
export const isPictureFile = ({ type = '' }) => type.startsWith('image/') && type !== 'image/svg+xml';

function shown({ width, height }) {
  const scale = Math.min(1, WIDTH_PX / width, HEIGHT_PX / height);
  return { width: Math.max(1, Math.round(width * scale)), height: Math.max(1, Math.round(height * scale)) };
}

export const pictureHeight = (picture) => shown(picture).height + AROUND_PX;

/** The picture above its question. A full browser gives the small copies up first, and then only the name is left. */
export function sentPicture(picture) {
  if (!picture) return '';
  if (!picture.preview) return `<div class="chat-msg__files"><tf-chip icon="image" truncate="middle">${escapeHtml(picture.name)}</tf-chip></div>`;
  const { width, height } = shown(picture);
  return `<img class="chat-msg__picture" src="${escapeAttr(picture.preview)}" alt="${escapeAttr(picture.name)}" width="${width}" height="${height}">`;
}

/** The line under a question whose picture the model no longer has; `again` offers it once more. */
export function usedPicture(used) {
  if (!used) return '';
  return `
    <div class="chat-msg__used">
      <span>${escapeHtml(t(used.again ? 'picture_used' : 'picture_used_pick'))}</span>
      ${used.again ? `<tf-button variant="ghost" size="sm" icon="image" data-act="picture-again">${escapeHtml(t('picture_again'))}</tf-button>` : ''}
    </div>`;
}

/** The picture of the message being written, and who answers when the model of the conversation cannot. */
export function composerPicture(picture) {
  const row = document.createElement('div');
  row.className = 'chat-picture';
  const { readers } = picture;
  if (!readers) {
    row.innerHTML = `<tf-spinner size="sm"></tf-spinner><span>${escapeHtml(picture.preview ? t('picture_checking') : pictureText('reading'))}</span>`;
  } else if (readers.refusal) {
    row.innerHTML = `<span class="chat-picture__refused" role="alert">${escapeHtml(readers.refusal)}</span>`;
  } else if (!readers.reads) {
    row.innerHTML = `<span>${escapeHtml(t('picture_other_model'))}</span><tf-select aria-label="${escapeAttr(t('picture_model'))}"></tf-select>`;
    const select = row.querySelector('tf-select');
    select.setOptions(readers.models.map((name) => ({ value: name, label: name })), picture.model);
    select.addEventListener('change', (event) => { picture.model = event.detail.value; });
  }
  if (picture.preview) {
    const thumbnail = document.createElement('tf-picture');
    thumbnail.setAttribute('compact', '');
    thumbnail.picture = picture;
    row.prepend(thumbnail);
  }
  return row;
}
