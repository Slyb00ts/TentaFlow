// =============================================================================
// File: sdk-runtime/form-radio-groups-renderer.js
// Description: Renderers for RadioGroup (0x030D) using <tf-radio-group> +
//              <tf-radio>, and RadioCardGroup (0x030E) using <tf-radio-group>
//              with card-styled radio children.
// Spec ref: tentaflow-sdk-spec/src/protocol/ui/form/groups.rs.
// =============================================================================

import {
  registerComponentRenderer,
  lookupComponentRenderer,
  registerTwoWayValueAdapter,
} from './component-renderer.js';
import { resolveBindRef, subscribeBindRef, tagBoundEdit } from './bind-resolver.js';
import { renderIcon } from './icon-renderer.js';

// =============================================================================
// Validators
// =============================================================================

const SELECT_VALUE_KINDS = new Set(['tstr', 'u32', 'i32', 'bool']);
const SELECT_VALUE_KEYS = new Set(['kind', 'value']);
const RADIO_OPTION_KEYS = new Set([0, 1, 2, 3]);
const RADIO_CARD_OPTION_KEYS = new Set([0, 1, 2, 3, 4, 5]);
const RADIO_ORIENTATIONS = new Set(['horizontal', 'vertical']);
const RADIO_CARD_VARIANTS = new Set(['default', 'compact', 'feature']);
const DENSITIES = new Set(['compact', 'default', 'comfortable']);
const BADGE_VARIANTS = new Set(['solid', 'soft', 'outline', 'pulse', 'dot']);
const TONES = new Set(['neutral', 'primary', 'success', 'warning', 'critical', 'info', 'muted']);
const INLINE_BADGE_KEYS = new Set([0, 1, 2, 3, 4, 5]);

function requireEnum(v, set, ctx) {
  if (typeof v !== 'string' || !set.has(v)) {
    throw new TypeError(`${ctx}: expected one of ${[...set].join('/')}, got ${JSON.stringify(v)}`);
  }
  return v;
}
function requireBool(v, ctx) {
  if (typeof v !== 'boolean') throw new TypeError(`${ctx}: expected boolean, got ${typeof v}`);
  return v;
}
function requireU8(v, ctx) {
  if (typeof v === 'bigint') {
    if (v < 0n || v > 0xFFn) throw new TypeError(`${ctx}: expected u8, got ${v}`);
    return Number(v);
  }
  if (!Number.isInteger(v) || v < 0 || v > 0xFF) throw new TypeError(`${ctx}: expected u8, got ${v}`);
  return v;
}
function requirePath(v, ctx) {
  if (!Array.isArray(v)) throw new TypeError(`${ctx}: expected StatePath`);
  return v;
}
function assertOnlyKnownFields(fields, allowedKeys, name) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(`${name}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`);
    }
  }
}
function assertOnlyKnownObjectKeys(obj, allowedKeys, ctx) {
  for (const k of Object.keys(obj)) {
    if (!allowedKeys.has(k)) throw new TypeError(`${ctx}: unexpected key '${k}'`);
  }
}

function parseSelectValue(sv, ctx) {
  if (!sv || typeof sv !== 'object') throw new TypeError(`${ctx}: SelectValue must be object`);
  assertOnlyKnownObjectKeys(sv, SELECT_VALUE_KEYS, ctx);
  if (!SELECT_VALUE_KINDS.has(sv.kind)) throw new TypeError(`${ctx}.kind unsupported: ${sv.kind}`);
  switch (sv.kind) {
    case 'tstr':
      if (typeof sv.value !== 'string') throw new TypeError(`${ctx}.value must be string`);
      return { tag: 'tstr', value: sv.value };
    case 'bool':
      if (typeof sv.value !== 'boolean') throw new TypeError(`${ctx}.value must be boolean`);
      return { tag: 'bool', value: sv.value };
    case 'u32': {
      let value = sv.value;
      if (typeof value === 'bigint') {
        if (value < 0n || value > 0xFFFFFFFFn) throw new TypeError(`${ctx}.value must be u32`);
        value = Number(value);
      } else if (!Number.isInteger(value) || value < 0 || value > 0xFFFFFFFF) {
        throw new TypeError(`${ctx}.value must be u32`);
      }
      return { tag: 'u32', value };
    }
    case 'i32': {
      let value = sv.value;
      if (typeof value === 'bigint') {
        if (value < -0x80000000n || value > 0x7FFFFFFFn) throw new TypeError(`${ctx}.value must be i32`);
        value = Number(value);
      } else if (!Number.isInteger(value) || value < -0x80000000 || value > 0x7FFFFFFF) {
        throw new TypeError(`${ctx}.value must be i32`);
      }
      return { tag: 'i32', value };
    }
  }
  throw new TypeError(`${ctx}.kind unsupported`);
}

function selectValueEquals(parsed, storeValue) {
  if (parsed.tag === 'tstr') return typeof storeValue === 'string' && storeValue === parsed.value;
  if (parsed.tag === 'bool') return typeof storeValue === 'boolean' && storeValue === parsed.value;
  if (parsed.tag === 'u32' || parsed.tag === 'i32') {
    if (typeof storeValue === 'number' && storeValue === parsed.value) return true;
    if (typeof storeValue === 'bigint' && storeValue === BigInt(parsed.value)) return true;
  }
  return false;
}

function parseRadioOption(raw, ctx) {
  if (!Array.isArray(raw)) throw new TypeError(`${ctx}: RadioOption must be FieldMap`);
  const seen = new Set();
  let value, label, hint = null, disabled;
  for (const entry of raw) {
    if (!Array.isArray(entry) || entry.length !== 2) throw new TypeError(`${ctx}: entry [u8, Value]`);
    const [k, v] = entry;
    if (!RADIO_OPTION_KEYS.has(k)) throw new TypeError(`${ctx}: unknown RadioOption key ${k}`);
    if (seen.has(k)) throw new TypeError(`${ctx}: duplicate key ${k}`);
    seen.add(k);
    switch (k) {
      case 0: value = parseSelectValue(v, `${ctx}.value`); break;
      case 1: label = v; break;
      case 2: if (v != null) hint = v; break;
      case 3: disabled = requireBool(v, `${ctx}.disabled`); break;
    }
  }
  if (value === undefined) throw new TypeError(`${ctx}: value required`);
  if (label === undefined) throw new TypeError(`${ctx}: label required`);
  if (disabled === undefined) throw new TypeError(`${ctx}: disabled required`);
  return { value, label, hint, disabled };
}

function parseInlineBadge(raw, ctx) {
  if (!Array.isArray(raw)) throw new TypeError(`${ctx}: InlineBadge must be FieldMap`);
  const seen = new Set();
  let variant, tone, label = null, count = null, icon = null, pulse;
  for (const entry of raw) {
    if (!Array.isArray(entry) || entry.length !== 2) throw new TypeError(`${ctx}: entry [u8, Value]`);
    const [k, v] = entry;
    if (!INLINE_BADGE_KEYS.has(k)) throw new TypeError(`${ctx}: unknown InlineBadge key ${k}`);
    if (seen.has(k)) throw new TypeError(`${ctx}: duplicate key ${k}`);
    seen.add(k);
    switch (k) {
      case 0: variant = requireEnum(v, BADGE_VARIANTS, `${ctx}.variant`); break;
      case 1: tone = requireEnum(v, TONES, `${ctx}.tone`); break;
      case 2: if (v != null) label = v; break;
      case 3: if (v != null) count = v; break;
      case 4: if (v != null) icon = v; break;
      case 5: pulse = requireBool(v, `${ctx}.pulse`); break;
    }
  }
  if (variant === undefined) throw new TypeError(`${ctx}: variant required`);
  if (tone === undefined) throw new TypeError(`${ctx}: tone required`);
  if (pulse === undefined) throw new TypeError(`${ctx}: pulse required`);
  return { variant, tone, label, count, icon, pulse };
}

function parseRadioCardOption(raw, ctx) {
  if (!Array.isArray(raw)) throw new TypeError(`${ctx}: RadioCardOption must be FieldMap`);
  const seen = new Set();
  let value, icon, title, description = null, badge = null, disabled;
  for (const entry of raw) {
    if (!Array.isArray(entry) || entry.length !== 2) throw new TypeError(`${ctx}: entry [u8, Value]`);
    const [k, v] = entry;
    if (!RADIO_CARD_OPTION_KEYS.has(k)) throw new TypeError(`${ctx}: unknown RadioCardOption key ${k}`);
    if (seen.has(k)) throw new TypeError(`${ctx}: duplicate key ${k}`);
    seen.add(k);
    switch (k) {
      case 0: value = parseSelectValue(v, `${ctx}.value`); break;
      case 1: icon = v; break;
      case 2: title = v; break;
      case 3: if (v != null) description = v; break;
      case 4: if (v != null) badge = parseInlineBadge(v, `${ctx}.badge`); break;
      case 5: disabled = requireBool(v, `${ctx}.disabled`); break;
    }
  }
  if (value === undefined) throw new TypeError(`${ctx}: value required`);
  if (icon === undefined || icon === null) throw new TypeError(`${ctx}: icon required`);
  if (title === undefined) throw new TypeError(`${ctx}: title required`);
  if (disabled === undefined) throw new TypeError(`${ctx}: disabled required`);
  return { value, icon, title, description, badge, disabled };
}

function applyTextBind(element, bindRef, ctx) {
  const apply = () => {
    const v = resolveBindRef(bindRef, ctx.store);
    element.textContent = v == null ? '' : String(v);
  };
  apply();
  ctx.registerCleanup(subscribeBindRef(bindRef, ctx.store, apply));
}

/// Shared store<->tf-radio-group wiring: keeps the group `value` attribute in
/// sync with the bound store path and re-dispatches the component's raw
/// 'change' ({ value: string }) as the SDK 'change' ({ value, kind }) payload.
function bindGroupSelection(group, options, bindPath, ctx) {
  const toGroupValue = (current) => {
    const match = options.find((opt) => selectValueEquals(opt.value, current));
    return match ? String(match.value.value) : '';
  };
  // A two_way bind writes through the group's `value` setter, which emits
  // 'change'; it must write the same value as the sync below, so a store
  // value no option carries never reaches the group.
  registerTwoWayValueAdapter(group, toGroupValue);
  const syncChecked = () => {
    let current;
    try { current = ctx.store.read(bindPath); } catch { current = undefined; }
    group.setAttribute('value', toGroupValue(current));
  };
  syncChecked();
  ctx.registerCleanup(ctx.store.subscribe(bindPath, syncChecked));

  const onChange = (e) => {
    // Our own SDK re-dispatch carries `kind`; let it through to handler-layer
    // listeners (they register after this one).
    if (e.detail && typeof e.detail.kind === 'string') return;
    e.stopImmediatePropagation();
    const rawVal = e.detail && e.detail.value;
    const opt = options.find((o) => String(o.value.value) === String(rawVal));
    if (!opt) return;
    group.dispatchEvent(tagBoundEdit(
      new (globalThis.CustomEvent || globalThis.Event)('change', {
        bubbles: false,
        detail: { value: opt.value.value, kind: opt.value.tag },
      }),
      bindPath
    ));
  };
  group.addEventListener('change', onChange);
  ctx.registerCleanup(() => group.removeEventListener('change', onChange));
}

// =============================================================================
// RadioGroup (0x030D) - uses <tf-radio-group> + <tf-radio> children
// =============================================================================

export const RADIO_GROUP_TAG = 0x030D;
const RADIO_GROUP_FIELD_KEYS = new Set([0, 1, 2, 3, 4]);

function renderRadioGroup(component, ctx) {
  assertOnlyKnownFields(component.fields, RADIO_GROUP_FIELD_KEYS, 'RadioGroup');

  const bindPath = requirePath(ctx.readField(component.fields, 0), 'RadioGroup.bind_path');
  const optionsRaw = ctx.readField(component.fields, 1);
  if (!Array.isArray(optionsRaw)) {
    throw new TypeError('RadioGroup.options: expected Array<RadioOption>');
  }
  if (optionsRaw.length === 0) {
    throw new TypeError('RadioGroup.options must be non-empty');
  }
  const options = optionsRaw.map((o, i) => parseRadioOption(o, `RadioGroup.options[${i}]`));
  const seenVals = new Set();
  for (const opt of options) {
    const key = `${opt.value.tag}:${opt.value.value}`;
    if (seenVals.has(key)) {
      throw new TypeError(`RadioGroup.options contains duplicate value ${key}`);
    }
    seenVals.add(key);
  }
  const orientation = requireEnum(ctx.readField(component.fields, 2), RADIO_ORIENTATIONS, 'RadioGroup.orientation');
  const labelBind = ctx.readField(component.fields, 3);
  const density = requireEnum(ctx.readField(component.fields, 4), DENSITIES, 'RadioGroup.density');

  const group = document.createElement('tf-radio-group');
  group.setAttribute('name', `tf-radio-group-${component.id}`);
  // `orientation` opts the component into the .tf-radio-group__list layout
  // hook so the host modifier classes below take effect.
  group.setAttribute('orientation', orientation);
  group.classList.add(`tf-radio-group--${orientation}`);
  group.classList.add(`tf-radio-group--density-${density}`);

  // Group label
  if (labelBind != null) {
    const lbl = document.createElement('div');
    lbl.classList.add('tf-radio-group__label');
    const lblId = `tf-radio-group-${component.id}-label`;
    lbl.setAttribute('id', lblId);
    applyTextBind(lbl, labelBind, ctx);
    group.appendChild(lbl);
    group.setAttribute('aria-labelledby', lblId);
  } else {
    if (component.a11y == null || component.a11y.label == null) {
      throw new TypeError('RadioGroup without label requires Component.a11y.label');
    }
    const initial = resolveBindRef(component.a11y.label, ctx.store);
    if (typeof initial !== 'string' || initial.trim().length === 0) {
      throw new TypeError('RadioGroup.a11y.label must resolve to non-blank string');
    }
    const applyAria = () => {
      const v = resolveBindRef(component.a11y.label, ctx.store);
      if (typeof v === 'string' && v.trim().length > 0) group.setAttribute('aria-label', v);
      else group.removeAttribute('aria-label');
    };
    applyAria();
    ctx.registerCleanup(subscribeBindRef(component.a11y.label, ctx.store, applyAria));
  }

  // Build <tf-radio> children
  options.forEach((opt) => {
    const radio = document.createElement('tf-radio');
    radio.setAttribute('value', String(opt.value.value));
    if (opt.disabled) radio.setAttribute('disabled', '');

    // Reactive label on tf-radio
    const applyLabel = () => {
      const v = resolveBindRef(opt.label, ctx.store);
      radio.setAttribute('label', v == null ? '' : String(v));
    };
    applyLabel();
    ctx.registerCleanup(subscribeBindRef(opt.label, ctx.store, applyLabel));

    // Reactive hint on tf-radio (optional)
    if (opt.hint != null) {
      const applyHint = () => {
        const v = resolveBindRef(opt.hint, ctx.store);
        const s = v == null ? '' : String(v);
        if (s) radio.setAttribute('hint', s);
        else radio.removeAttribute('hint');
      };
      applyHint();
      ctx.registerCleanup(subscribeBindRef(opt.hint, ctx.store, applyHint));
    }

    group.appendChild(radio);
  });

  bindGroupSelection(group, options, bindPath, ctx);

  return group;
}

// =============================================================================
// RadioCardGroup (0x030E) - card-styled radio group
// =============================================================================

export const RADIO_CARD_GROUP_TAG = 0x030E;
const RADIO_CARD_GROUP_FIELD_KEYS = new Set([0, 1, 2, 3]);

function renderRadioCardGroup(component, ctx) {
  assertOnlyKnownFields(component.fields, RADIO_CARD_GROUP_FIELD_KEYS, 'RadioCardGroup');

  const bindPath = requirePath(ctx.readField(component.fields, 0), 'RadioCardGroup.bind_path');
  const optionsRaw = ctx.readField(component.fields, 1);
  if (!Array.isArray(optionsRaw)) {
    throw new TypeError('RadioCardGroup.options: expected Array<RadioCardOption>');
  }
  if (optionsRaw.length === 0) {
    throw new TypeError('RadioCardGroup.options must be non-empty');
  }
  const options = optionsRaw.map((o, i) => parseRadioCardOption(o, `RadioCardGroup.options[${i}]`));
  const seenVals = new Set();
  for (const opt of options) {
    const key = `${opt.value.tag}:${opt.value.value}`;
    if (seenVals.has(key)) {
      throw new TypeError(`RadioCardGroup.options contains duplicate value ${key}`);
    }
    seenVals.add(key);
  }
  const columns = requireU8(ctx.readField(component.fields, 2), 'RadioCardGroup.columns');
  if (columns === 0) throw new TypeError('RadioCardGroup.columns must be > 0');
  const variant = requireEnum(ctx.readField(component.fields, 3), RADIO_CARD_VARIANTS, 'RadioCardGroup.variant');

  const group = document.createElement('tf-radio-group');
  group.setAttribute('cards', '');
  group.setAttribute('name', `tf-radio-card-group-${component.id}`);
  group.classList.add(`tf-radio-card-group--variant-${variant}`);
  group.style.setProperty('--tf-radio-card-cols', String(columns));

  if (component.a11y == null || component.a11y.label == null) {
    throw new TypeError('RadioCardGroup requires Component.a11y.label (no label field in spec)');
  }
  const initial = resolveBindRef(component.a11y.label, ctx.store);
  if (typeof initial !== 'string' || initial.trim().length === 0) {
    throw new TypeError('RadioCardGroup.a11y.label must resolve to non-blank string');
  }
  const applyAria = () => {
    const v = resolveBindRef(component.a11y.label, ctx.store);
    if (typeof v === 'string' && v.trim().length > 0) group.setAttribute('aria-label', v);
    else group.removeAttribute('aria-label');
  };
  applyAria();
  ctx.registerCleanup(subscribeBindRef(component.a11y.label, ctx.store, applyAria));

  options.forEach((opt, idx) => {
    const radio = document.createElement('tf-radio');
    radio.setAttribute('card', '');
    radio.setAttribute('value', String(opt.value.value));
    if (opt.disabled) radio.setAttribute('disabled', '');

    const iconEl = renderIcon(opt.icon, `RadioCardGroup.options[${idx}].icon`);
    iconEl.classList.add('tf-radio-card-group__icon');

    const body = document.createElement('div');
    body.classList.add('tf-radio-card-group__body');
    const title = document.createElement('span');
    title.classList.add('tf-radio-card-group__title');
    applyTextBind(title, opt.title, ctx);
    body.appendChild(title);
    if (opt.description != null) {
      const desc = document.createElement('span');
      desc.classList.add('tf-radio-card-group__description');
      applyTextBind(desc, opt.description, ctx);
      body.appendChild(desc);
    }

    radio.appendChild(iconEl);
    radio.appendChild(body);

    if (opt.badge != null) {
      const badgeEl = renderInlineBadge(opt.badge, ctx);
      badgeEl.classList.add('tf-radio-card-group__badge');
      radio.appendChild(badgeEl);
    }

    group.appendChild(radio);
  });

  bindGroupSelection(group, options, bindPath, ctx);

  return group;
}

function renderInlineBadge(badge, ctx) {
  const el = document.createElement('span');
  el.classList.add('tf-inline-badge');
  el.classList.add(`tf-inline-badge--variant-${badge.variant}`);
  el.classList.add(`tf-inline-badge--tone-${badge.tone}`);
  if (badge.pulse) el.classList.add('tf-inline-badge--pulse');

  if (badge.icon != null) {
    const ic = renderIcon(badge.icon, 'InlineBadge.icon');
    ic.classList.add('tf-inline-badge__icon');
    el.appendChild(ic);
  }
  if (badge.label != null) {
    const lbl = document.createElement('span');
    lbl.classList.add('tf-inline-badge__label');
    applyTextBind(lbl, badge.label, ctx);
    el.appendChild(lbl);
  }
  if (badge.count != null) {
    const cnt = document.createElement('span');
    cnt.classList.add('tf-inline-badge__count');
    applyTextBind(cnt, badge.count, ctx);
    el.appendChild(cnt);
  }
  return el;
}

// =============================================================================
// Registration
// =============================================================================

export function registerFormRadioGroupsRenderers() {
  if (!lookupComponentRenderer(RADIO_GROUP_TAG)) {
    registerComponentRenderer(RADIO_GROUP_TAG, renderRadioGroup);
  }
  if (!lookupComponentRenderer(RADIO_CARD_GROUP_TAG)) {
    registerComponentRenderer(RADIO_CARD_GROUP_TAG, renderRadioCardGroup);
  }
}
