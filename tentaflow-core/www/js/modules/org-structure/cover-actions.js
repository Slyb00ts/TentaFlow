// =============================================================================
// File: modules/org-structure/cover-actions.js
// Description: Entering absences and covers, the same way on the structure
//   screen and on a person's profile: the two forms, and the menu of an entry
//   that exists. A person writes their own; an administrator anybody's. The
//   server decides, this module only does not offer what it would refuse.
//
//   The forms talk in the LAST day (inclusive); the wire's end is exclusive.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { addDays } from '/js/lib/date-format.js';
import { TfToast } from '/js/components/tf-toast.js';
import { exclusiveEnd, lastDayOf, rangeText, scopeKind } from '/js/modules/org-structure/cover-model.js';
import { dateInput, formGrid, personInput, selectInput } from '/js/modules/org-structure/form.js';
import { et, personHtml } from '/js/modules/org-structure/texts.js';
import { block, hint, need, openForm } from '/js/modules/org-structure/windows.js';
import { orgWrite, writeErrorText } from '/js/modules/org-structure/write.js';

const SCOPES = ['all', 'approvals', 'escalations'];

/** The label of a wire scope; a project scope carries its id. */
export const scopeLabel = (scope) => et(`scope_${scopeKind(scope)}`);

export const rangeLabel = (item) => rangeText(item.validFrom, item.validTo, { from: et('range_from') });

/**
 * @param {{ people: () => Array<{ key: string, name: string, note?: string }>, photo: (key: string) => string|null }} source
 *   whom the forms list; the state of the structure screen is one
 * @param {{ reload: () => Promise<void>, today: () => string, me: () => string, isAdmin: () => boolean }} context
 *   `me` is the id of the signed-in user
 */
export function createCoverActions(source, { reload, today, me, isAdmin }) {
  const nameOf = (key) => source.people().find((p) => p.key === key)?.name ?? '';

  async function done(message) {
    TfToast.show({ message, tone: 'success' });
    // The write has happened; a list that could not be read again shows it the next time.
    await reload().catch(() => {});
  }

  /** The person an entry is about: chosen by an administrator, fixed for everybody else and for an existing entry. */
  function personField(key, fixed) {
    if (!fixed) return selectInput(source.people().filter((p) => p.key.startsWith('user:')).map((p) => [p.key, p.name]), key);
    const line = block(personHtml(source, { key, name: nameOf(key) }), 'os-who');
    line.value = key;
    return line;
  }

  const lastDay = (value) => dateInput(lastDayOf(value));

  function checkDays(from, last) {
    need(from.value, 'first_day_needed');
    need(!last.value || last.value >= from.value, 'last_before_first');
  }

  /** `absence` is the entry to change; without one a new absence is entered, with who stands in when that is known. */
  function absenceForm(absence, userId, anchor) {
    const key = `user:${userId ?? me()}`;
    const who = personField(key, Boolean(absence) || !isAdmin());
    const first = dateInput(absence?.validFrom ?? today());
    const last = lastDay(absence ? absence.validTo : addDays(today(), 1));
    const by = absence ? null : personInput(source, { none: et('no_cover') });
    openForm({
      title: absence ? et('absence_title', { person: nameOf(key) }) : et('absence_new'), icon: 'calendar', anchor, submitLabel: et('save_fields'),
      sections: [
        formGrid([[et('person'), who], [et('first_day'), first], [et('last_day'), last], by && [et('stands_in_for'), by]]),
        hint(et('absence_privacy')),
      ],
      submit: async () => {
        need(who.value, 'person_needed');
        checkDays(first, last);
        need(!by?.value || by.value !== who.value, 'cover_self');
        const validTo = exclusiveEnd(last.value);
        if (absence) {
          await orgWrite('orgAbsenceUpdateRequest', { id: absence.id, validFrom: first.value, ...(validTo ? { validTo } : {}), clear: validTo ? [] : ['valid_to'] });
        } else {
          const days = { validFrom: first.value, validTo };
          await orgWrite('orgAbsenceAddRequest', { userId: who.value.slice(5), ...days, kind: 'other' });
          if (by.value) {
            // The absence stands whatever becomes of the cover.
            await orgWrite('orgDeputySetRequest', { userId: who.value.slice(5), deputyUserId: by.value.slice(5), scope: 'all', ...days })
              .catch((err) => TfToast.show({ message: et('cover_failed', { reason: err.message }), tone: 'warning' }));
          }
        }
        await done(et('absence_saved', { person: nameOf(who.value) }));
      },
    });
  }

  function coverForm(cover, userId, anchor) {
    const key = `user:${cover?.userId ?? userId ?? me()}`;
    const who = personField(key, Boolean(cover) || !isAdmin());
    const by = cover ? personField(`user:${cover.deputyUserId}`, true) : personInput(source, { skip: isAdmin() ? [] : [key] });
    // The scope of one project is given by that project; the form keeps it.
    const scopes = [...SCOPES, ...(cover && !SCOPES.includes(cover.scope) ? [cover.scope] : [])];
    const scope = selectInput(scopes.map((x) => [x, scopeLabel(x)]), cover?.scope ?? 'all');
    const first = dateInput(cover?.validFrom ?? today());
    const last = lastDay(cover ? cover.validTo : addDays(today(), 8));
    openForm({
      title: cover ? et('cover_title', { person: nameOf(key) }) : et('cover_new'), icon: 'users', anchor, submitLabel: et('save_fields'),
      sections: [formGrid([
        [et('cover_whom'), who], [et('stands_in_for'), by], [et('scope'), scope, et('scope_hint')], [et('first_day'), first], [et('last_day'), last],
      ])],
      submit: async () => {
        need(who.value, 'person_needed');
        need(by.value, 'cover_needed');
        need(by.value !== who.value, 'cover_self');
        checkDays(first, last);
        const validTo = exclusiveEnd(last.value);
        if (cover) {
          await orgWrite('orgDeputyUpdateRequest', {
            id: cover.id, scope: scope.value, validFrom: first.value, ...(validTo ? { validTo } : {}), clear: validTo ? [] : ['valid_to'],
          });
        } else await orgWrite('orgDeputySetRequest', { userId: who.value.slice(5), deputyUserId: by.value.slice(5), scope: scope.value, validFrom: first.value, validTo });
        await done(et('cover_saved', { deputy: nameOf(by.value), person: nameOf(who.value) }));
      },
    });
  }

  async function write(kind, payload, message) {
    try {
      await orgWrite(kind, payload);
    } catch (err) {
      TfToast.show({ message: err.code ? writeErrorText(err) : err.message, tone: 'danger' });
      return;
    }
    await done(message);
  }

  /** An entry that has started can be ended today; one that is over belongs to the record and only an administrator corrects it. */
  function entryMenu(entry, { edit, end, remove }) {
    const started = entry.validFrom <= today();
    const tomorrow = addDays(today(), 1);
    if (!isAdmin() && entry.validTo && entry.validTo <= today()) return [{ label: et('entry_over'), icon: 'info', disabled: true, run() {} }];
    return [
      { label: et('entry_edit'), icon: 'edit', run: edit },
      ...(started && (!entry.validTo || entry.validTo > tomorrow) ? [{ label: et('entry_end'), icon: 'check', run: () => end(tomorrow) }] : []),
      ...(isAdmin() || !started ? [{ label: et('entry_remove'), icon: 'trash', danger: true, run: remove }] : []),
    ];
  }

  return {
    addAbsence: ({ userId = null, anchor = null } = {}) => absenceForm(null, userId, anchor),
    addDeputy: ({ userId = null, anchor = null } = {}) => coverForm(null, userId, anchor),

    absenceMenu: (absence, anchor) => entryMenu(absence, {
      edit: () => absenceForm(absence, absence.userId, anchor),
      end: (tomorrow) => write('orgAbsenceUpdateRequest', { id: absence.id, validTo: tomorrow, clear: [] }, et('absence_ends')),
      remove: () => write('orgAbsenceDeleteRequest', { id: absence.id }, et('absence_removed')),
    }),

    coverMenu: (cover, anchor) => entryMenu(cover, {
      edit: () => coverForm(cover, cover.userId, anchor),
      end: (tomorrow) => write('orgDeputyEndRequest', { id: cover.id, from: tomorrow }, et('cover_ends')),
      // A cover that ends the day it begins is taken away as if it had never been.
      remove: () => write('orgDeputyEndRequest', { id: cover.id, from: cover.validFrom }, et('cover_removed')),
    }),
  };
}

export const coverHeading = (cover) => et('cover_line', { deputy: cover.deputyName, person: cover.userName });

export const absenceHeading = (name, absence) => `${name}: ${rangeLabel(absence)}`;

/** The members a cover can be chosen from as `{ key, name }` (open to every member, unlike the list of users). */
export async function memberPeople() {
  const { members } = await ApiBinary.one('orgMemberListRequest', {});
  return (members ?? []).map((m) => ({ key: `user:${m.userId}`, name: m.displayName || '-', note: '' })).sort((a, b) => a.name.localeCompare(b.name));
}

