// ===== File: modules/s3/who-box.js - the field that finds a person, a group or a program by name =====

import { T, tailOf, twins } from '/js/modules/s3/format.js';
import { errorText } from '/js/modules/s3/errors.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import '/js/components/tf-combobox.js';

/** The server looks for a name from this many characters on. */
const FIND_FROM = 2;
const FIND_AFTER_MS = 250;

/**
 * Makes the `tf-combobox` `box` a choice of one person, group or program:
 * `{ type, id, login, name, members, arn }`. People and groups are asked of
 * the server as the name is typed; `programs` are at hand. `say(text)` gets
 * the line that goes with the field, `onPick(subject)` every choice and, with
 * `null`, its end.
 */
export function whoBox(box, { api, programs = [], say, onPick }) {
  const found = createReadings();
  const doubled = twins(programs.map((p) => p.name));
  let type = '';
  let offered = [];
  let picked = null;
  let timer = null;

  const about = (s) => (s.type === 'group' ? T('who.group_of', { n: Number(s.members) }) : s.type === 'key' ? (doubled.has(s.name) ? tailOf(s.id) : '') : s.login !== s.name ? s.login : '');
  const offer = (list) => { offered = list; box.options = list.map((s) => ({ value: s.id, label: s.name, description: about(s) })); };
  const pick = (subject) => { picked = subject; onPick(picked); };
  const idle = () => say(type !== 'key' ? T(`who.type_${type}`, { n: FIND_FROM }) : programs.length ? '' : T('who.no_key'));

  /** Only the answer to the last thing typed is offered. */
  function look(typed) {
    clearTimeout(timer);
    if (typed.length < FIND_FROM) { offer([]); idle(); return; }
    timer = setTimeout(async () => {
      const of = type;
      try {
        await found.read(() => api.findSubjects(typed), ({ subjects, more }) => {
          if (picked || of !== type || box.value.trim() !== typed) return;
          const fits = subjects.filter((s) => s.subjectType === type)
            .map((s) => ({ type, id: s.subjectId, login: s.login, name: s.name, members: s.members, arn: s.arn }));
          offer(fits);
          say(T(fits.length ? `who.pick_${type}` : more ? 'who.longer' : 'who.not_found'));
        });
      } catch (err) {
        if (found.open) say(errorText(err));
      }
    }, FIND_AFTER_MS);
  }

  box.addEventListener('change', (e) => {
    pick(offered.find((s) => s.id === e.detail?.value) || null);
    if (!picked) idle();
  });
  box.addEventListener('input', () => {
    // Typing after a choice means the choice is no longer what the field says.
    if (picked && box.value !== picked.name) { pick(null); idle(); }
    if (!picked && type !== 'key') look(box.value.trim());
  });

  return {
    get picked() { return picked; },
    /** Whether something is typed that stands for nobody yet. */
    get undecided() { return !picked && box.value.trim() !== ''; },
    /** Empties the field and looks for subjects of this type from now on. */
    start(next) {
      type = next;
      clearTimeout(timer);
      box.value = '';
      box.toggleAttribute('min-chars', false);
      if (type !== 'key') box.setAttribute('min-chars', String(FIND_FROM));
      offer(type === 'key' ? programs : []);
      pick(null);
      idle();
    },
    stop() { clearTimeout(timer); found.stop(); },
  };
}
