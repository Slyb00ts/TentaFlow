// =============================================================================
// File: sdk-runtime/ui-limits.js
// Description: Applies the value limits of UI fields. Two tables: the
// catalog's (generated from tentaflow-sdk-spec protocol/ui/limits.rs, the
// rules docs/ADDON_UI_COMPONENT_CATALOG_v1.md states, which Core's tree walk
// enforces) and the renderers' own display preconditions below, which Core
// does not check. A value either refuses is a DisplayError: the component
// shows a placeholder in its place (ComponentRenderer.render), the panel and
// the Batch carrying it stay.
// =============================================================================

import { UI_LIMITS, UI_BIND_LIMITS } from '/js/generated/ui-limits.js';

export { UI_BIND_LIMITS };

/// A value of the right wire type that this component cannot display.
export class DisplayError extends TypeError {
  constructor(message) {
    super(message);
    this.name = 'DisplayError';
  }
}

// What a renderer needs to display a field, beyond the catalog: a chart
// needs a height, items it keys must differ, a range must be ordered.
const DISPLAY_LIMITS = {
  AreaChart: { limits: [{ field: "height_px", min: 0, minExclusive: true }, { field: "series", length: true, min: 1 }], unique: [{ field: "series", key: 0, nested: null }] },
  BarChart: { limits: [{ field: "height_px", min: 0, minExclusive: true }, { field: "series", length: true, min: 1 }], unique: [{ field: "series", key: 0, nested: null }] },
  LineChart: { limits: [{ field: "height_px", min: 0, minExclusive: true }, { field: "series", length: true, min: 1 }], unique: [{ field: "series", key: 0, nested: null }] },
  StackedBar: { limits: [{ field: "height_px", min: 0, minExclusive: true }, { field: "segments", length: true, min: 1 }], unique: [{ field: "segments", key: 0, nested: null }] },
  PieChart: { limits: [{ field: "height_px", min: 0, minExclusive: true }, { field: "max_segments", min: 0, minExclusive: true }] },
  Sparkline: { limits: [{ field: "width_px", min: 0, minExclusive: true }, { field: "height_px", min: 0, minExclusive: true }] },
  Heatmap: { limits: [{ field: "cell_size_px", min: 0, minExclusive: true }], unique: [{ field: "rows", key: 0, nested: null }, { field: "columns", key: 0, nested: null }] },
  Gauge: { limits: [{ field: "size_px", min: 0, minExclusive: true }], orders: [{ lower: "min", upper: "max", strict: true }] },
  AvatarGroup: { limits: [{ field: "max_visible", min: 0, minExclusive: true }] },
  JsonViewer: { limits: [{ field: "max_height_px", min: 0, minExclusive: true }] },
  Markdown: { limits: [{ field: "max_height_px", min: 0, minExclusive: true }] },
  RichText: { limits: [{ field: "max_height_px", min: 0, minExclusive: true }] },
  MonoBlock: { limits: [{ field: "max_height_px", min: 0, minExclusive: true }] },
  CodeBlock: { limits: [{ field: "max_height_px", min: 0, minExclusive: true }] },
  Text: { limits: [{ field: "max_lines", min: 0, minExclusive: true }] },
  Paragraph: { limits: [{ field: "max_lines", min: 0, minExclusive: true }] },
  List: { limits: [{ field: "max_visible", min: 0, minExclusive: true }] },
  ProgressBar: { limits: [{ field: "max", min: 0, minExclusive: true }] },
  RatingDisplay: { limits: [{ field: "max", min: 0, minExclusive: true }] },
  Badge: { limits: [{ field: "max", min: 0, minExclusive: true, when: { field: "count", present: true } }] },
  Table: { limits: [{ field: "row_key_field", length: true, min: 1 }], unique: [{ field: "columns", key: 0, nested: null }] },
  IconButton: { limits: [{ field: "aria_label", length: true, trim: true, min: 1 }] },
  TablePagination: { limits: [{ field: "page_size", min: 0, minExclusive: true }] },
  Autocomplete: { limits: [{ field: "debounce_ms", min: 0, minExclusive: true }] },
  DateRangePicker: { limits: [{ field: "max_range_days", min: 0, minExclusive: true }], orders: [{ lower: "min_date", upper: "max_date", strict: false }] },
  TimePicker: { limits: [{ field: "step_minutes", min: 0, minExclusive: true }] },
  DateTimePicker: { limits: [{ field: "step_minutes", min: 0, minExclusive: true }], orders: [{ lower: "min_datetime", upper: "max_datetime", strict: false }] },
  FileInput: { limits: [{ field: "max_files", min: 0, minExclusive: true }, { field: "max_files", max: 1, when: { field: "multiple", equals: false } }] },
  MultiSelect: { limits: [{ field: "max_selections", min: 0, minExclusive: true }] },
  TagInput: { limits: [{ field: "max_tags", min: 0, minExclusive: true }] },
  MentionInput: { limits: [{ field: "trigger_chars", length: true, min: 1 }] },
  ColorPicker: { limits: [{ field: "allowed_tokens", length: true, min: 1 }] },
  RadioGroup: { limits: [{ field: "options", length: true, min: 1 }], unique: [{ field: "options", key: 0, nested: null }] },
  RadioCardGroup: { limits: [{ field: "options", length: true, min: 1 }], unique: [{ field: "options", key: 0, nested: null }] },
  SegmentedControl: { limits: [{ field: "options", length: true, min: 1 }] },
  Textarea: { limits: [{ field: "rows", min: 0, minExclusive: true }], orders: [{ lower: "rows", upper: "max_rows", strict: false }] },
  Slider: { limits: [{ field: "step", min: 0, minExclusive: true }], orders: [{ lower: "min", upper: "max", strict: true }] },
  RangeSlider: { limits: [{ field: "step", min: 0, minExclusive: true }, { field: "min_separation", min: 0 }], orders: [{ lower: "min", upper: "max", strict: true }], spans: [{ span: "min_separation", lower: "min", upper: "max" }] },
  SliderRow: { limits: [{ field: "step", min: 0, minExclusive: true }], orders: [{ lower: "min", upper: "max", strict: true }] },
  NumericInput: { limits: [{ field: "step", min: 0, minExclusive: true }], orders: [{ lower: "min", upper: "max", strict: false }] },
  CurrencyInput: { limits: [{ field: "step", min: 0, minExclusive: true }], orders: [{ lower: "min", upper: "max", strict: false }] },
  Form: { limits: [{ field: "children", length: true, min: 1 }] },
  FormGroup: { limits: [{ field: "children", length: true, min: 1 }] },
  FormSection: { limits: [{ field: "children", length: true, min: 1 }] },
  Sheet: { limits: [{ field: "detents", length: true, min: 1 }] },
  FilterChipDef: { limits: [{ field: "id", length: true, min: 1 }] },
  MenuItem: { limits: [{ field: "id", length: true, min: 1 }] },
  NavTab: { limits: [{ field: "id", length: true, min: 1 }] },
  TabItem: { limits: [{ field: "id", length: true, min: 1 }] },
  SidebarItem: { limits: [{ field: "id", length: true, min: 1 }] },
  AccordionItem: { limits: [{ field: "id", length: true, min: 1 }] },
  Split: { limits: [{ field: "primary_slot", length: true, min: 1 }, { field: "secondary_slot", length: true, min: 1 }], orders: [{ lower: "min_primary", upper: "max_primary", strict: false }] },
  Tabs: { limits: [{ field: "content_slot", length: true, min: 1 }], unique: [{ field: "items", key: 0, nested: null }] },
  Sidebar: { limits: [{ field: "header_slot", length: true, min: 1 }, { field: "footer_slot", length: true, min: 1 }], unique: [{ field: "items", key: 0, nested: 7 }] },
  RichEditor: { limits: [{ field: "aside_slot", length: true, min: 1 }, { field: "meta_slot", length: true, min: 1 }] },
  TimelineItem: { limits: [{ field: "ts_ms", min: -8640000000000000, max: 8640000000000000 }] },
  ChartAxis: { limits: [{ field: "min", min: 0, minExclusive: true, when: { field: "scale", equals: "log" } }, { field: "max", min: 0, minExclusive: true, when: { field: "scale", equals: "log" } }], orders: [{ lower: "min", upper: "max", strict: true }] },
  "GridTrack.Equal": { limits: [{ field: "count", min: 0, minExclusive: true, max: 256 }] },
  "GridTrack.Explicit": { limits: [{ field: "cols", length: true, min: 1, max: 256 }] },
  "GridCol.Fr": { limits: [{ field: "value", min: 0, minExclusive: true }] },
  "GridCol.Px": { limits: [{ field: "value", max: 100000 }] },
  "TableColumnWidth.Px": { limits: [{ field: "value", min: 1 }] },
  "TableColumnWidth.Fr": { limits: [{ field: "value", min: 1 }] },
  "AspectRatio.Custom": { limits: [{ field: "ratio", min: 0, minExclusive: true }] },
  "IconRef.Asset": { limits: [{ field: "ref_", length: true, min: 1 }, { field: "size_px", min: 0, minExclusive: true }] },
  "AvatarRef.Image": { limits: [{ field: "ref_", length: true, min: 1 }] },
  "HeatmapScale.Logarithmic": { limits: [{ field: "min", min: 0, minExclusive: true }, { field: "max", min: 0, minExclusive: true }, { field: "base", min: 1, minExclusive: true }], orders: [{ lower: "min", upper: "max", strict: true }] },
  "HeatmapScale.Categorical": { limits: [{ field: "buckets", length: true, min: 1 }] },
  "ValueFormat.Number": { limits: [{ field: "decimals", max: 20 }] },
  "ValueFormat.Percent": { limits: [{ field: "decimals", max: 20 }] },
  "HeatmapScale.Linear": { orders: [{ lower: "min", upper: "max", strict: true }] },
  DatePicker: { orders: [{ lower: "min_date", upper: "max_date", strict: false }] },
  NavTabs: { unique: [{ field: "items", key: 0, nested: null }] },
  FilterChips: { unique: [{ field: "chips", key: 0, nested: null }] },
  MenuButton: { unique: [{ field: "items", key: 0, nested: null }] },
  Menu: { unique: [{ field: "items", key: 0, nested: null }] },
  Tree: { unique: [{ field: "row_menu", key: 0, nested: null }] },
  Timeline: { unique: [{ field: "items", key: 0, nested: null }] },
};

const NO_RULES = Object.freeze({ limits: [], orders: [], spans: [], unique: [] });
const rulesOf = (table, owner) => ({ ...NO_RULES, ...table[owner] });

const asNumber = (v) => (typeof v === 'bigint' ? Number(v) : v);
// What Rust's `str::trim` removes (Unicode White_Space).
const WHITE_SPACE_ENDS = /^\p{White_Space}+|\p{White_Space}+$/gu;
// Text is measured in characters (code points), as Rust counts them, or in
// UTF-8 bytes where the catalog says bytes.
const textLength = (t) => [...t].length;
const UTF8 = new TextEncoder();

function holds(when, values) {
  if (when == null) return true;
  const v = values[when.field];
  if ('present' in when) return v != null;
  return v === when.equals;
}

function admits(rule, n) {
  if (typeof n !== 'number' || Number.isNaN(n)) return false;
  if (rule.min != null && (rule.minExclusive ? !(n > rule.min) : !(n >= rule.min))) return false;
  if (rule.max != null && n > rule.max) return false;
  return rule.oneOf == null || rule.oneOf.includes(n);
}

// An ISO date or local date-time orders by the instant it names, so
// `12:00` and `12:00:00` are the same time; a number by itself. Text that
// is no date is not ordered here.
function orderable(v) {
  if (typeof v !== 'string') return asNumber(v);
  const t = Date.parse(/T\d\d:\d\d$/.test(v) ? `${v}:00` : v);
  return Number.isNaN(t) ? null : t;
}

const keyText = (v) => JSON.stringify(v, (_k, x) => (typeof x === 'bigint' ? `${x}n` : x));

// The first value of field `key` two items of a raw FieldMap list share
// (and, with `nested`, the items of the lists under that field).
function repeatedKey(list, key, nested, seen) {
  if (!Array.isArray(list)) return undefined;
  for (const item of list) {
    if (!Array.isArray(item)) continue;
    const field = (k) => item.find((entry) => Array.isArray(entry) && entry[0] === k)?.[1];
    const v = field(key);
    if (v !== undefined) {
      const text = keyText(v);
      if (seen.has(text)) return text;
      seen.add(text);
    }
    if (nested !== null) {
      const twice = repeatedKey(field(nested), key, nested, seen);
      if (twice !== undefined) return twice;
    }
  }
  return undefined;
}

function describe(rule) {
  const low = rule.min == null ? '' : `${rule.minExclusive ? '>' : '>='} ${rule.min}`;
  const high = rule.max == null ? '' : `<= ${rule.max}`;
  const set = rule.oneOf == null ? '' : `one of ${rule.oneOf.join(', ')}`;
  return [low, high, set].filter(Boolean).join(' and ');
}

function apply(rules, values, label) {
  for (const rule of rules.limits) {
    const v = values[rule.field];
    if (v == null || !holds(rule.when, values)) continue;
    const n = !rule.length ? asNumber(v)
      : typeof v !== 'string' ? v.length
        : rule.bytes ? UTF8.encode(v).length
          : textLength(rule.trim ? v.replace(WHITE_SPACE_ENDS, '') : v);
    if (!admits(rule, n)) {
      const what = rule.length ? 'length' : 'value';
      throw new DisplayError(`${label}.${rule.field} ${what} must be ${describe(rule)}, got ${n}`);
    }
  }
  for (const { lower, upper, strict } of rules.orders) {
    const a = values[lower] == null ? null : orderable(values[lower]);
    const b = values[upper] == null ? null : orderable(values[upper]);
    if (a == null || b == null) continue;
    if (strict ? !(a < b) : !(a <= b)) {
      throw new DisplayError(`${label}.${lower} must be ${strict ? '<' : '<='} ${upper}`);
    }
  }
  for (const { field, key, nested } of rules.unique) {
    const twice = repeatedKey(values[field], key, nested, new Set());
    if (twice !== undefined) throw new DisplayError(`${label}.${field}: an item key repeats`);
  }
  for (const { span, lower, upper } of rules.spans) {
    const s = values[span];
    const lo = values[lower];
    const hi = values[upper];
    if (s == null || lo == null || hi == null) continue;
    if (asNumber(s) > asNumber(hi) - asNumber(lo)) {
      throw new DisplayError(`${label}.${span} must be <= ${upper} - ${lower}`);
    }
  }
}

/// The catalog's and the renderer's limits of `owner` ("AreaChart",
/// "GridTrack.Equal") applied to its decoded fields, keyed by the Rust field
/// name. An absent (null/undefined) field is not checked. Throws a
/// DisplayError naming the field.
export function checkLimits(owner, values, label = owner) {
  if (!UI_LIMITS[owner] && !DISPLAY_LIMITS[owner]) {
    throw new Error(`ui-limits: no limits are declared for ${owner}`);
  }
  apply(rulesOf(UI_LIMITS, owner), values, label);
  apply(rulesOf(DISPLAY_LIMITS, owner), values, label);
  return values;
}
