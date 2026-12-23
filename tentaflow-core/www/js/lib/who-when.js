// ===== File: lib/who-when.js - who did something and when, said the same way on every screen =====

import { I18n } from '/js/i18n.js';
import { uiLocale } from './date-format.js';
import { dateTimeFormat } from './intl-cache.js';

/** A moment given in seconds: "23 gru 2026, 10:00". */
export const when = (epoch) => dateTimeFormat(uiLocale(), { dateStyle: 'medium', timeStyle: 'short' })
  .format(new Date(Number(epoch) * 1000));

/** The person behind an `AccountRef`, or TentaFlow itself. A removed account keeps its number, and only that. */
export function who(account) {
  if (!account) return 'TentaFlow';
  return account.name ?? I18n.t('common.account_removed', { id: account.id });
}
