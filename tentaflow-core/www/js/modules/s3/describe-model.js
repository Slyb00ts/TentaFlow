// ===== File: modules/s3/describe-model.js - what a file is, told from its content, and the fields it is described with =====

import { T, decimalMark, fmtDay } from '/js/modules/s3/format.js';
import { dateField, esc, ico, input, select } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';

/** The kinds the store tells apart, as `S3FileKind.kind` names them. */
export const FILE_KINDS = ['fastq', 'bam', 'cram', 'vcf', 'bcf', 'dicom', 'tiff', 'jp2', 'jpeg', 'png', 'webp', 'gif', 'bmp', 'heic'];
export const UNRECOGNISED = 'unrecognised';
const NAMES = { jp2: 'JPEG 2000', webp: 'WebP' };
export const kindName = (kind) => NAMES[kind] || String(kind || '').toUpperCase();

/** "BAM", "VCF (bgzip)"; "nierozpoznany" for a file whose content is something else than its name says. */
export function kindText(kind) {
  if (!kind) return '';
  if (kind.kind === UNRECOGNISED) return T('what.unrecognised');
  return kind.packing ? `${kindName(kind.kind)} (${kind.packing})` : kindName(kind.kind);
}

export const DOUBTS = ['empty', 'unknown', 'not_what_named', 'another_kind', 'truncated', 'damaged', 'customer_key'];
/** Why a file was not recognised, as a sentence; empty for one that was. */
export function kindWhy(kind) {
  const { code, params = {} } = kind?.doubt || {};
  if (!DOUBTS.includes(code)) return '';
  const { looks, named } = params;
  return T(`what.${code}`, { looks: kindName(looks || named), named: kindName(named || looks) });
}
/** An ordinary document is no known kind either, and that says nothing about it. The others are worth a look. */
const isOdd = (kind) => Boolean(kind?.doubt) && !['unknown', 'empty', 'customer_key'].includes(kind.doubt.code);
/** The kind in a list of files, with a sign on a file that is not what its name says. */
export function kindCell(kind) {
  if (!kind?.doubt) return esc(kindText(kind));
  const why = kindWhy(kind);
  return isOdd(kind) ? `<span class="s3p-odd" title="${escapeAttr(why)}">${ico('warning')}<span>${esc(kindText(kind))}</span></span>` : '';
}

/** The fields every bucket begins with; the server leaves their names to the reader's language. */
export const STANDARD = ['analysis-type', 'material-source', 'platform', 'operator'];
export const standardLabel = (name) => (STANDARD.includes(name) ? T(`usual.${name.replace('-', '_')}`) : '');
export const fieldLabel = (f) => f.label || standardLabel(f.name) || f.name;
/** A file's own time, set on its page like a field: `30`, `60`, `90` or `forever`. */
export const KEEP_DAYS = 'keep-days';
export const termText = (days) => (days ? T('lock.days', { n: days }) : T('keep.forever'));
export const valueOf = (metadata, field) => metadata.find((m) => m.name === field.name)?.value || '';

const NUMBER = /^[+-]?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i;
const DAY = /^(\d{4})-(\d{2})-(\d{2})$/;
/** Whether a value is one the field takes. A program may have written any other. */
export function fits(field, value) {
  if (field.holds === 'list') return field.options.includes(value);
  if (field.holds === 'number') return NUMBER.test(value);
  return field.holds !== 'date' || DAY.test(value);
}
/** A value as a person reads it. */
export function valueText(field, value) {
  if (field.holds === 'term') return termText(Number(value) || 0);
  if (field.holds === 'number' && NUMBER.test(value)) return value.replace('.', decimalMark());
  const day = field.holds === 'date' && DAY.exec(value);
  return day ? fmtDay(new Date(Number(day[1]), Number(day[2]) - 1, Number(day[3])).getTime()) : value;
}
/** A typed value as it is kept: "3,5" is a number too. */
export function typedValue(field, text) {
  const value = String(text ?? '').trim();
  return field.holds === 'number' && NUMBER.test(value.replace(',', '.')) ? value.replace(',', '.') : value;
}

/** The control a field is filled in with; `none` is what a list says when nothing is chosen. */
export function fieldInput(field, value, { none = T('common.none'), hint = '' } = {}) {
  const role = `f:${field.name}`;
  const label = fieldLabel(field);
  if (field.holds === 'list') {
    // A value from before the list was changed is not lost by opening the window.
    const other = value && !field.options.includes(value) ? [[value, value]] : [];
    return select(role, label, [['', none], ...field.options.map((o) => [o, o]), ...other], value, { hint });
  }
  // A date that is none would show as an empty field, and be taken away by a save.
  if (field.holds === 'date' && (!value || DAY.test(value))) return dateField(role, label, value, { hint });
  return input(role, label, valueText(field, value), { hint, maxlength: 1024 });
}
