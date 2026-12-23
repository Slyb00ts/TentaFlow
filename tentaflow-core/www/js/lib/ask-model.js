// ===== File: lib/ask-model.js - one question to a model outside any conversation =====
//
// It goes the way Chat sends one: the same data protection decides about it and Events records it.
// Nothing asked here and nothing the model answers is kept.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { PictureRefused, pictureStop, sendPicture } from '/js/lib/picture.js';
import { protectionStop } from '/js/lib/protection-stop.js';
import { isStreamFault } from '/js/lib/stream-fault.js';

const T = (key) => I18n.t(`ask_model.${key}`);

const reasonOf = (raw) => protectionStop(raw) || pictureStop(raw)?.message || T('failed');

/**
 * Asks and returns the answer, which grows as it comes: `{ running, sending, text, failure, runId,
 * seconds }`. `changed(answer)` is called after every change; `answer.stop()` ends the question and
 * calls nothing more. `picture` is what `openPicture` gave, the rest is a `chatStreamRequest`.
 */
export function askModel({ picture, ...question }, changed) {
  const started = performance.now();
  const left = new AbortController();
  let close = null;
  const answer = { running: true, sending: picture ? 0 : null, text: '', failure: '', runId: null, seconds: 0 };
  const end = () => {
    answer.running = false;
    left.abort();
    close?.();
  };
  const finish = (failure = '') => {
    if (!answer.running) return;
    end();
    answer.failure = failure || (answer.text.trim() ? '' : T('no_answer'));
    answer.seconds = Math.max(1, Math.round((performance.now() - started) / 1000));
    changed(answer);
  };
  const onPart = (part) => {
    answer.sending = part < 1 ? part : null;
    changed(answer);
  };
  const ask = async () => {
    const upload = picture ? await sendPicture(picture.file, { signal: left.signal, onPart }) : undefined;
    const unsubscribe = await ApiBinary.subscribe('chatStreamRequest', { ...question, picture: upload }, {
      onChunk: (body) => {
        if (!answer.running) return;
        answer.runId ??= body.runId;
        if (!body.delta) return;
        if (isStreamFault(body.delta)) {
          finish(reasonOf(body.delta));
          return;
        }
        answer.text += body.delta;
        changed(answer);
      },
      onEnd: (body) => {
        // The whole text comes with the end as well, for when chunks were lost.
        if (!answer.text && body.text) answer.text = body.text;
        finish(body._variant === 'StreamBody.Closed' ? T('lost') : '');
      },
      onError: (error) => finish(reasonOf(error.message ?? '')),
    });
    if (answer.running) close = unsubscribe;
    else unsubscribe();
  };
  ask().catch((err) => finish(err instanceof PictureRefused ? err.message : T('lost')));
  answer.stop = end;
  return answer;
}
