// =============================================================================
// Plik: sdk-runtime/layout-containers-renderers.js
// Opis: Rendererzy containerów Layout (Faza 6 Krok 3.3a-2):
//   - Flex    (tag 0x0101) - flexbox container
//   - Grid    (tag 0x0102) - CSS Grid z GridTrack + GridChild
//   - Stack   (tag 0x0103) - Flex column z domyślnymi gap="md", align="stretch"
//   - Cluster (tag 0x0104) - horizontal auto-wrap flow
//   - Split   (tag 0x0105) - 2-pane split with optional resizable divider;
//               a dragged size is kept client-side under Split.size_path
// Flex, Stack, Cluster, Box and Split update in place on a re-pushed fragment
// (containers keep their element and reconcile their children by id).
// ScrollContainer (0x0112) lives in form-search-scroll-renderer.js.
// Spec ref: `tentaflow-sdk-spec/src/protocol/ui/layout/containers.rs`.
// =============================================================================

import {
  registerComponentRenderer,
  lookupComponentRenderer,
  registerComponentUpdater,
  containerUpdater,
  lookupComponentUpdater,
  injectResponsiveCss,
  localSetState,
  createCleanupScope,
  jsonKey,
} from './component-renderer.js';
import { parseDimensionToken } from './data-specialised-renderer.js';
import { I18n } from '../i18n.js';
import { setAttr } from '../lib/dom-patch.js';
import { checkLimits } from './ui-limits.js';

// =============================================================================
// Token whitelisty (spec §1.5 / §3)
// =============================================================================

const SPACINGS = new Set([
  'zero', 'xxs', 'xs', 'sm', 'md', 'lg', 'xl', 'xxl',
]);
const FLEX_DIRECTIONS = new Set([
  'row', 'row_reverse', 'column', 'column_reverse',
]);
const FLEX_JUSTIFIES = new Set([
  'start', 'end', 'center', 'space_between', 'space_around', 'space_evenly',
]);
const FLEX_ALIGNS = new Set(['start', 'end', 'center', 'baseline', 'stretch']);
const FLEX_WRAPS = new Set(['no_wrap', 'wrap', 'wrap_reverse']);
const BACKGROUND_TOKENS = new Set([
  'none', 'subtle', 'muted', 'accent', 'inverse', 'surface', 'raised',
]);
const RADIUS_TOKENS = new Set([
  'none', 'xs', 'sm', 'md', 'lg', 'xl', 'pill', 'circle',
]);

function requireEnum(value, set, ctx) {
  if (typeof value !== 'string' || !set.has(value)) {
    throw new TypeError(
      `${ctx}: expected one of ${[...set].join('/')}, got ${JSON.stringify(value)}`
    );
  }
  return value;
}

function optionalEnum(value, set, ctx) {
  if (value === undefined) return undefined;
  return requireEnum(value, set, ctx);
}

function requireArray(value, ctx) {
  if (!Array.isArray(value)) {
    throw new TypeError(`${ctx}: expected Array, got ${typeof value}`);
  }
  return value;
}

function requireU8(value, ctx) {
  if (typeof value === 'bigint') {
    if (value < 0n || value > 0xFFn) {
      throw new TypeError(`${ctx}: expected u8 (0..=255), got ${value}`);
    }
    return Number(value);
  }
  if (!Number.isInteger(value) || value < 0 || value > 0xFF) {
    throw new TypeError(`${ctx}: expected u8 (0..=255), got ${value}`);
  }
  return value;
}

function requireU32(value, ctx) {
  if (typeof value === 'bigint') {
    if (value < 0n || value > 0xFFFFFFFFn) {
      throw new TypeError(`${ctx}: expected u32, got ${value}`);
    }
    return Number(value);
  }
  if (!Number.isInteger(value) || value < 0 || value > 0xFFFFFFFF) {
    throw new TypeError(`${ctx}: expected u32, got ${value}`);
  }
  return value;
}

/// Odrzuca każdy klucz FieldMap-y, który nie jest w `allowedKeys`. Mirror
/// Rust `unknown_field(...)` - addon wysyłający nieznane pole MUSI dostać
/// błąd zamiast cichego ignorowania.
function assertOnlyKnownFields(fields, allowedKeys, componentName) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(
        `${componentName}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`
      );
    }
  }
}

/// Sprawdza, że obiekt union-wariantu ma WYŁĄCZNIE klucze z whitelist'y.
/// Mirror Rust per-variant `ensure_extras_absent` w decoderach inline.rs.
function assertOnlyKnownObjectKeys(obj, allowedKeys, ctx) {
  for (const k of Object.keys(obj)) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(`${ctx}: unexpected key '${k}'`);
    }
  }
}

function assertOnlyKnownFieldMapKeys(fields, allowedKeys, ctx) {
  if (!Array.isArray(fields)) throw new TypeError(`${ctx}: expected FieldMap`);
  // Mirror of Rust `ensure_no_duplicate_keys` - a duplicate key would
  // silently resolve first-wins in readField, so reject it outright.
  const seen = new Set();
  for (const entry of fields) {
    if (!Array.isArray(entry) || entry.length !== 2) throw new TypeError(`${ctx}: entry must be [u8, Value]`);
    if (!allowedKeys.has(entry[0])) {
      throw new TypeError(`${ctx}: unexpected key ${entry[0]}`);
    }
    if (seen.has(entry[0])) {
      throw new TypeError(`${ctx}: duplicate key ${entry[0]}`);
    }
    seen.add(entry[0]);
  }
}


// =============================================================================
// BoxStyle (spec §1.5) - shared container styling (margin/padding/border/
// background/radius/dimensions/overflow). Px values go to inline style
// (controlled fields, not free CSS); tokens map to `var(--tf-*)` variables.
// =============================================================================

const OVERFLOWS = new Set(['visible', 'hidden', 'auto', 'scroll']);
const BORDER_LINE_STYLES = new Set(['solid', 'dashed', 'none']);
// BorderColor → theme CSS var. Mirror of Rust enum `BorderColor` in tokens.rs.
const BORDER_COLOR_CSS = {
  default: 'var(--tf-border)',
  hover: 'var(--tf-border-hover)',
  accent: 'var(--tf-accent-1)',
  success: 'var(--tf-success)',
  warning: 'var(--tf-warning)',
  danger: 'var(--tf-danger)',
  transparent: 'transparent',
};

function requireU16(value, ctx) {
  if (typeof value === 'bigint') {
    if (value < 0n || value > 0xFFFFn) {
      throw new TypeError(`${ctx}: expected u16 (0..=65535), got ${value}`);
    }
    return Number(value);
  }
  if (!Number.isInteger(value) || value < 0 || value > 0xFFFF) {
    throw new TypeError(`${ctx}: expected u16 (0..=65535), got ${value}`);
  }
  return value;
}

/// SpaceValue / RadiusValue: `{kind:"token", value:<tstr>}` | `{kind:"px", value:u16}`.
/// `tokenSet` is the token whitelist, `cssVarPrefix` e.g. 'tf-space'.
function spaceLikeToCss(raw, tokenSet, cssVarPrefix, ctx) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new TypeError(`${ctx}: expected {kind, value} object`);
  }
  assertOnlyKnownObjectKeys(raw, new Set(['kind', 'value']), ctx);
  switch (raw.kind) {
    case 'token': {
      const t = requireEnum(raw.value, tokenSet, `${ctx}.token`);
      return `var(--${cssVarPrefix}-${t})`;
    }
    case 'px': {
      const v = requireU16(raw.value, `${ctx}.px.value`);
      return `${v}px`;
    }
    default:
      throw new TypeError(`${ctx}.kind must be 'token'/'px', got ${raw.kind}`);
  }
}

// EdgeValues / BorderEdges edges and CornerValues corners are int-keyed
// FieldMaps: 0=top/top_left, 1=right/top_right, 2=bottom/bottom_right,
// 3=left/bottom_left. Mirror of Rust `#[cbor(map)]` in inline.rs.
const EDGE_KEYS = new Set([0, 1, 2, 3]);

function applyEdgeValues(el, raw, cssProp, ctx) {
  assertOnlyKnownFieldMapKeys(raw, EDGE_KEYS, ctx);
  const sides = ['Top', 'Right', 'Bottom', 'Left'];
  for (let i = 0; i < 4; i += 1) {
    const v = readFieldMap(raw, i);
    if (v === undefined) continue;
    el.style[`${cssProp}${sides[i]}`] =
      spaceLikeToCss(v, SPACINGS, 'tf-space', `${ctx}.${sides[i].toLowerCase()}`);
  }
}

// BorderSide: 0=width_px(u8), 1=color(BorderColor), 2=style(BorderLineStyle).
const BORDER_SIDE_KEYS = new Set([0, 1, 2]);

// Longhands instead of the `borderTop` shorthand - precise and independent
// of shorthand-parser behavior in the test environment.
function applyBorderSide(el, raw, side, ctx) {
  if (!Array.isArray(raw)) throw new TypeError(`${ctx}: BorderSide must be FieldMap`);
  assertOnlyKnownFieldMapKeys(raw, BORDER_SIDE_KEYS, ctx);
  const width = requireU8(readFieldMap(raw, 0), `${ctx}.width_px`);
  const colorToken = readFieldMap(raw, 1);
  if (typeof colorToken !== 'string' || !(colorToken in BORDER_COLOR_CSS)) {
    throw new TypeError(`${ctx}.color: unknown BorderColor ${JSON.stringify(colorToken)}`);
  }
  const style = requireEnum(readFieldMap(raw, 2), BORDER_LINE_STYLES, `${ctx}.style`);
  if (style === 'none') {
    el.style[`border${side}Style`] = 'none';
    return;
  }
  el.style[`border${side}Width`] = `${width}px`;
  el.style[`border${side}Style`] = style;
  el.style[`border${side}Color`] = BORDER_COLOR_CSS[colorToken];
}

function applyBorderEdges(el, raw, ctx) {
  assertOnlyKnownFieldMapKeys(raw, EDGE_KEYS, ctx);
  const sides = ['Top', 'Right', 'Bottom', 'Left'];
  for (let i = 0; i < 4; i += 1) {
    const v = readFieldMap(raw, i);
    if (v === undefined) continue;
    applyBorderSide(el, v, sides[i], `${ctx}.${sides[i].toLowerCase()}`);
  }
}

function applyCornerValues(el, raw, ctx) {
  assertOnlyKnownFieldMapKeys(raw, EDGE_KEYS, ctx);
  const corners = ['TopLeft', 'TopRight', 'BottomRight', 'BottomLeft'];
  for (let i = 0; i < 4; i += 1) {
    const v = readFieldMap(raw, i);
    if (v === undefined) continue;
    el.style[`border${corners[i]}Radius`] =
      spaceLikeToCss(v, RADIUS_TOKENS, 'tf-radius', `${ctx}.${corners[i]}`);
  }
}

/// Local reader for an int-keyed FieldMap (pair-array [[u8, Value], ...]) -
/// like ctx.readField, but also usable for nested BoxStyle structures.
function readFieldMap(fields, key) {
  for (const [k, v] of fields) {
    if (k === key) return v;
  }
  return undefined;
}

const BOX_STYLE_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]);

// ShadowToken (spec tokens.rs) → box-shadow. Elevation scale reuses the shared
// theme shadow tokens; `accent_glow` maps to the accent halo (as used by the
// translation output pane / live stage). `none` clears any inherited shadow.
const SHADOW_TOKEN_CSS = {
  none: 'none',
  subtle: 'var(--tf-shadow-sm)',
  medium: 'var(--tf-shadow)',
  elevated: 'var(--tf-shadow-lg)',
  floating: 'var(--tf-shadow-xl)',
  accent_glow: 'var(--tf-glow-accent)',
};

/// Applies BoxStyle (spec §1.5) to an element. `raw` is an int-keyed FieldMap:
/// 0=margin, 1=padding, 2=border, 3=background, 4=radius, 5=width, 6=height,
/// 7=min_width, 8=min_height, 9=max_width, 10=max_height, 11=overflow_x,
/// 12=overflow_y. Called AFTER the container token classes - inline style
/// overrides classes per the CSS cascade.
export function applyBoxStyle(el, raw, ctx) {
  if (raw === undefined) return;
  if (!Array.isArray(raw)) throw new TypeError(`${ctx}: BoxStyle must be FieldMap`);
  assertOnlyKnownFieldMapKeys(raw, BOX_STYLE_KEYS, ctx);

  const margin = readFieldMap(raw, 0);
  if (margin !== undefined) applyEdgeValues(el, margin, 'margin', `${ctx}.margin`);
  const padding = readFieldMap(raw, 1);
  if (padding !== undefined) applyEdgeValues(el, padding, 'padding', `${ctx}.padding`);
  const border = readFieldMap(raw, 2);
  if (border !== undefined) applyBorderEdges(el, border, `${ctx}.border`);
  const background = readFieldMap(raw, 3);
  if (background !== undefined) {
    const b = requireEnum(background, BACKGROUND_TOKENS, `${ctx}.background`);
    el.style.background = `var(--tf-bg-${b})`;
  }
  const radius = readFieldMap(raw, 4);
  if (radius !== undefined) applyCornerValues(el, radius, `${ctx}.radius`);

  const dims = [
    [5, 'width'], [6, 'height'], [7, 'minWidth'], [8, 'minHeight'],
    [9, 'maxWidth'], [10, 'maxHeight'],
  ];
  for (const [key, prop] of dims) {
    const v = readFieldMap(raw, key);
    if (v === undefined) continue;
    const t = parseDimensionToken(v, `${ctx}.${prop}`);
    el.style[prop] = t === 'full' ? '100%' : t === 'fit_content' ? 'fit-content' : t;
  }

  const overflowX = readFieldMap(raw, 11);
  if (overflowX !== undefined) {
    el.style.overflowX = requireEnum(overflowX, OVERFLOWS, `${ctx}.overflow_x`);
  }
  const overflowY = readFieldMap(raw, 12);
  if (overflowY !== undefined) {
    el.style.overflowY = requireEnum(overflowY, OVERFLOWS, `${ctx}.overflow_y`);
  }
  const shadow = readFieldMap(raw, 13);
  if (shadow !== undefined) {
    if (typeof shadow !== 'string' || !(shadow in SHADOW_TOKEN_CSS)) {
      throw new TypeError(`${ctx}.shadow: unknown ShadowToken ${JSON.stringify(shadow)}`);
    }
    el.style.boxShadow = SHADOW_TOKEN_CSS[shadow];
  }
}

// =============================================================================
// ResponsiveRule (spec inline.rs) - container-query driven layout adaptation.
// A container declares a list of overrides keyed by a `max_width`; the renderer
// generates `@container addon (max-width: Npx)` rules scoped by a stable
// `data-responsive="<hash>"` attribute set on the element. No per-addon CSS -
// the same declaration renders identically for every addon.
// =============================================================================

// Breakpoint token → px. Mirrors the mapping documented on `Breakpoint`
// (tokens.rs): 640/768/1024/1280/1536/1920.
const BREAKPOINT_PX = { xs: 640, sm: 768, md: 1024, lg: 1280, xl: 1536, xxl: 1920 };

const RESPONSIVE_RULE_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

// `ResponsiveRule.sheet` (SheetDetent) → height of the bottom sheet, a share
// of the Split it covers on the scale of the Sheet overlay's detents.
const SHEET_HEIGHTS = { small: '25%', medium: '50%', large: '75%', full: '100%' };

function requireI32(value, ctx) {
  if (typeof value === 'bigint') {
    if (value < -2147483648n || value > 2147483647n) {
      throw new TypeError(`${ctx}: expected i32, got ${value}`);
    }
    return Number(value);
  }
  if (!Number.isInteger(value) || value < -2147483648 || value > 2147483647) {
    throw new TypeError(`${ctx}: expected i32, got ${value}`);
  }
  return value;
}

/// FNV-1a 32-bit hex - a compact, stable content hash for the generated rules
/// so identical declarations dedup to one injected `@container` block.
function fnv1aHex(str) {
  let h = 0x811c9dc5;
  for (let i = 0; i < str.length; i += 1) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16).padStart(8, '0');
}

/// ContainerWidth `{kind:'token'|'px', value}` → px number. Token maps through
/// the Breakpoint scale; px is taken verbatim (u16).
function containerWidthToPx(raw, ctx) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new TypeError(`${ctx}: ContainerWidth must be {kind, value}`);
  }
  assertOnlyKnownObjectKeys(raw, new Set(['kind', 'value']), ctx);
  switch (raw.kind) {
    case 'token': {
      if (typeof raw.value !== 'string' || !(raw.value in BREAKPOINT_PX)) {
        throw new TypeError(`${ctx}.token: unknown Breakpoint ${JSON.stringify(raw.value)}`);
      }
      return BREAKPOINT_PX[raw.value];
    }
    case 'px':
      return requireU16(raw.value, `${ctx}.px`);
    default:
      throw new TypeError(`${ctx}.kind must be 'token'/'px', got ${raw.kind}`);
  }
}

/// Applies a container's `responsive: Vec<ResponsiveRule>` by generating scoped
/// `@container addon` rules. `rulesRaw` is an Array of int-keyed FieldMaps:
/// 0=max_width(ContainerWidth), 1=direction, 2=gap, 3=align, 4=justify,
/// 5=padding(EdgeValues), 6=min_height(DimensionToken), 7=order(i32), 8=hidden,
/// 9=width(DimensionToken), 10=hidden_unless(StatePath), 11=sheet,
/// 12=wrap(bool).
/// `direction`/`gap`/`align`/`justify`/`padding`/`min_height` retarget the
/// container's own flex layout at that width; `order`/`hidden` reposition or
/// hide the container within ITS parent (self-as-flex-child), so all fields
/// target the same `[data-responsive]` element. `hidden_unless` hides it at
/// that width while the state value is falsy: the generated rule tests a
/// token in `data-responsive-shown`, which a store subscription keeps current,
/// so the width stays a container query and the state a plain attribute.
export function applyResponsive(el, rulesRaw, ctx, name) {
  if (rulesRaw === undefined || rulesRaw === null) return;
  if (!Array.isArray(rulesRaw)) {
    throw new TypeError(`${name}.responsive: expected Array<ResponsiveRule>`);
  }
  if (rulesRaw.length === 0) return;

  const decls = [];
  for (let i = 0; i < rulesRaw.length; i += 1) {
    const rule = rulesRaw[i];
    const rctx = `${name}.responsive[${i}]`;
    if (!Array.isArray(rule)) throw new TypeError(`${rctx}: ResponsiveRule must be FieldMap`);
    assertOnlyKnownFieldMapKeys(rule, RESPONSIVE_RULE_KEYS, rctx);
    const maxWidthRaw = readFieldMap(rule, 0);
    if (maxWidthRaw === undefined) throw new TypeError(`${rctx}.max_width is required`);
    const maxPx = containerWidthToPx(maxWidthRaw, `${rctx}.max_width`);

    const props = [];
    const dir = readFieldMap(rule, 1);
    if (dir !== undefined) {
      props.push(['flex-direction', requireEnum(dir, FLEX_DIRECTIONS, `${rctx}.direction`).replace(/_/g, '-')]);
    }
    const gap = readFieldMap(rule, 2);
    if (gap !== undefined) {
      props.push(['gap', `var(--tf-space-${requireEnum(gap, SPACINGS, `${rctx}.gap`)})`]);
    }
    const align = readFieldMap(rule, 3);
    if (align !== undefined) {
      props.push(['align-items', flexAlignToCss(requireEnum(align, FLEX_ALIGNS, `${rctx}.align`))]);
    }
    const justify = readFieldMap(rule, 4);
    if (justify !== undefined) {
      props.push(['justify-content', flexJustifyToCss(requireEnum(justify, FLEX_JUSTIFIES, `${rctx}.justify`))]);
    }
    const padding = readFieldMap(rule, 5);
    if (padding !== undefined) {
      assertOnlyKnownFieldMapKeys(padding, EDGE_KEYS, `${rctx}.padding`);
      const sides = [['top', 0], ['right', 1], ['bottom', 2], ['left', 3]];
      for (const [sideName, k] of sides) {
        const sv = readFieldMap(padding, k);
        if (sv === undefined) continue;
        props.push([`padding-${sideName}`, spaceLikeToCss(sv, SPACINGS, 'tf-space', `${rctx}.padding.${sideName}`)]);
      }
    }
    const minHeight = readFieldMap(rule, 6);
    if (minHeight !== undefined) {
      const t = parseDimensionToken(minHeight, `${rctx}.min_height`);
      props.push(['min-height', t === 'full' ? '100%' : t === 'fit_content' ? 'fit-content' : t]);
    }
    const order = readFieldMap(rule, 7);
    if (order !== undefined) {
      props.push(['order', String(requireI32(order, `${rctx}.order`))]);
    }
    const hidden = readFieldMap(rule, 8);
    if (hidden !== undefined && typeof hidden !== 'boolean') throw new TypeError(`${rctx}.hidden: expected bool`);
    const width = readFieldMap(rule, 9);
    if (width !== undefined) {
      const t = parseDimensionToken(width, `${rctx}.width`);
      props.push(['width', t === 'full' ? '100%' : t === 'fit_content' ? 'fit-content' : t]);
      // Inline min/max-width (fixed side panel) must not survive the override.
      props.push(['min-width', '0']);
      props.push(['max-width', 'none']);
    }
    const unlessRaw = readFieldMap(rule, 10);
    let unless = null;
    if (unlessRaw !== undefined && unlessRaw !== null) {
      if (!Array.isArray(unlessRaw) || unlessRaw.length === 0) {
        throw new TypeError(`${rctx}.hidden_unless: expected StatePath`);
      }
      unless = unlessRaw;
    }
    // Below the width the children go on as many lines as they need; a row
    // that collapses by priority then has room and gives nothing up.
    const wrap = readFieldMap(rule, 12);
    if (wrap !== undefined) {
      if (typeof wrap !== 'boolean') throw new TypeError(`${rctx}.wrap: expected bool`);
      props.push(['flex-wrap', wrap ? 'wrap' : 'nowrap']);
    }
    const sheetRaw = readFieldMap(rule, 11);
    const sheet = sheetRaw === undefined || sheetRaw === null
      ? null
      : requireEnum(sheetRaw, new Set(Object.keys(SHEET_HEIGHTS)), `${rctx}.sheet`);
    if (props.length === 0 && unless === null && hidden === undefined && sheet === null) continue; // max_width only
    decls.push({ maxPx, props, unless, hidden, sheet });
  }
  if (decls.length === 0) return;

  // Hash from a canonical ascending order - deterministic and independent of
  // author order, so identical declarations always dedup to one injection.
  const ascending = [...decls].sort((a, b) => a.maxPx - b.maxPx);
  // A rule's `hidden_unless` token is its place in this order, so the CSS
  // does not depend on the path and equal layouts still share one block.
  ascending.forEach((d, i) => { d.token = d.unless ? String(i) : null; });
  const canonical = ascending
    .map((d) => `${d.maxPx}{${d.props.map(([k, v]) => `${k}:${v}`).join(';')}}${d.token ? `?${d.token}` : ''}`
      + (d.hidden === undefined ? '' : `!${d.hidden ? 1 : 0}`)
      + (d.sheet ? `~${d.sheet}` : ''))
    .join('|');
  const hash = fnv1aHex(canonical);
  el.setAttribute('data-responsive', hash);
  bindResponsiveShown(el, ascending.filter((d) => d.token), ctx);

  // Emit blocks in DESCENDING max_width order: at a narrow width several
  // `@container (max-width: N)` blocks match at once, and equal-specificity
  // rules resolve by source order (later wins). Putting the smaller breakpoint
  // LAST lets it override the wider one for the same property.
  //
  // Every property is `!important`: the base layout is applied as INLINE style
  // (e.g. `el.style.flexDirection`, `el.style.background`) by the container
  // renderers, and inline style beats any stylesheet rule - including
  // `@container` - without `!important`. This is the intended, deliberate
  // responsive override of the deliberately-inline base.
  const descending = [...decls].sort((a, b) => b.maxPx - a.maxPx);
  const sel = `[data-responsive="${hash}"]`;
  const cssText = `${descending
    .map((d) => {
      const own = d.props.length
        ? `${sel}{${d.props.map(([k, v]) => `${k}:${v} !important`).join(';')}}`
        : '';
      const unless = d.token ? hiddenZoneCss(`${sel}:not([data-responsive-shown~="${d.token}"])`) : '';
      const sheet = d.sheet ? sheetCss(sel, SHEET_HEIGHTS[d.sheet]) : '';
      const block = `@container addon (max-width: ${d.maxPx}px){${own}${sheet}${unless}}`;
      if (d.hidden !== true) return block;
      // `hidden: true` holds down to the next narrower rule that says
      // `hidden: false`; display has no value to restore over the inline base,
      // so the wider rule stops matching there instead.
      const shownBelow = ascending.filter((o) => o.hidden === false && o.maxPx < d.maxPx).pop();
      const range = shownBelow
        ? `(width > ${shownBelow.maxPx}px) and (max-width: ${d.maxPx}px)`
        : `(max-width: ${d.maxPx}px)`;
      return `${block}\n@container addon ${range}{${hiddenZoneCss(sel)}}`;
    })
    .join('\n')}\n`;
  injectResponsiveCss(hash, cssText);
}

/// A zone hidden by `hidden_unless` or a responsive `hidden` takes its Split
/// pane with it, and the other pane gets the whole Split: past its declared
/// and dragged size and max size, and the whole height instead of a stacked
/// split's 45vh share.
function hiddenZoneCss(zone) {
  const split = `.tf-split:has(> .tf-split__pane > ${zone})`;
  return `${zone}{display:none !important}`
    + `.tf-split__pane:has(> ${zone}){display:none !important}`
    + `${split} > .tf-split__pane`
    + '{flex:1 1 auto !important;max-width:none !important;max-height:none !important;min-height:0 !important}'
    + `${split} > .tf-split__divider{display:none !important}`;
}

/// A container presented as a bottom sheet over the other pane of its Split
/// (N10's context panel over the note). It is placed against the Split, not the
/// viewport, so it ends where the Split ends - above a phone's bottom bar laid
/// out after it. Its own pane takes no room and the other keeps the whole
/// height; a hidden zone rule, emitted after this, still removes the sheet with
/// its pane.
function sheetCss(sel, height) {
  const split = `.tf-split:has(> .tf-split__pane > ${sel})`;
  return `${split}{position:relative !important}`
    + `${sel}{position:absolute !important;left:0 !important;right:0 !important;top:auto !important;`
    + `bottom:0 !important;z-index:40 !important;width:auto !important;min-width:0 !important;`
    + `max-width:none !important;height:${height} !important;min-height:0 !important;`
    + 'max-height:none !important;box-sizing:border-box !important;overflow-y:auto !important;'
    + 'padding:0 var(--tf-space-md) env(safe-area-inset-bottom) !important;'
    + 'background:var(--tf-bg-card) !important;border:1px solid var(--tf-border) !important;'
    + 'border-bottom:0 !important;border-radius:var(--tf-radius-lg) var(--tf-radius-lg) 0 0 !important;'
    + 'box-shadow:0 -12px 32px rgba(0,0,0,.45) !important}'
    + `${sel}::before{content:"";display:block;flex:0 0 auto;width:36px;height:4px;`
    + 'margin:8px auto 4px;border-radius:999px;background:var(--tf-border)}'
    + `${split} > .tf-split__pane{flex:1 1 auto !important;max-height:none !important;min-height:0 !important}`
    + `${split} > .tf-split__pane:has(> ${sel}){flex:0 0 0 !important;position:static !important;`
    + 'overflow:visible !important}'
    + `${split} > .tf-split__divider{display:none !important}`;
}

/// Truthiness of a state value as the addon means it: absent, null, false,
/// zero and the empty string hide; anything else shows.
function stateTruthy(v) {
  return v != null && v !== false && v !== 0 && v !== 0n && v !== '';
}

/// Keeps `data-responsive-shown` = the tokens of the `hidden_unless` rules
/// whose state value is truthy. Subscriptions live as long as this render.
function bindResponsiveShown(el, rules, ctx) {
  if (rules.length === 0) return;
  const read = (path) => {
    try {
      return ctx.store.read(path);
    } catch {
      return null;
    }
  };
  const apply = () => {
    const shown = rules.filter((d) => stateTruthy(read(d.unless))).map((d) => d.token).join(' ');
    if (el.getAttribute('data-responsive-shown') !== shown) el.setAttribute('data-responsive-shown', shown);
  };
  // Written on every render: a rehost drops the attributes its renderer did
  // not write this time.
  el.setAttribute('data-responsive-shown', '');
  apply();
  for (const d of rules) ctx.registerCleanup(ctx.store.subscribe(d.unless, apply));
}

// =============================================================================
// Flex (0x0101)
// =============================================================================

export const FLEX_TAG = 0x0101;

const FLEX_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);

function renderFlex(component, ctx) {
  assertOnlyKnownFields(component.fields, FLEX_FIELD_KEYS, 'Flex');
  const direction = requireEnum(
    ctx.readField(component.fields, 0),
    FLEX_DIRECTIONS,
    'Flex.direction'
  );
  // §3 0x0101: gap absent → default "md".
  const gapRaw = ctx.readField(component.fields, 1);
  const gap = gapRaw === undefined ? 'md' : requireEnum(gapRaw, SPACINGS, 'Flex.gap');
  const justify = requireEnum(
    ctx.readField(component.fields, 2),
    FLEX_JUSTIFIES,
    'Flex.justify'
  );
  const align = requireEnum(
    ctx.readField(component.fields, 3),
    FLEX_ALIGNS,
    'Flex.align'
  );
  const wrap = requireEnum(
    ctx.readField(component.fields, 4),
    FLEX_WRAPS,
    'Flex.wrap'
  );
  const childrenRaw = ctx.readField(component.fields, 5);
  const children = childrenRaw === undefined ? [] : requireArray(childrenRaw, 'Flex.children');
  const padding = optionalEnum(
    ctx.readField(component.fields, 6),
    SPACINGS,
    'Flex.padding'
  );
  const background = optionalEnum(
    ctx.readField(component.fields, 7),
    BACKGROUND_TOKENS,
    'Flex.background'
  );
  const radius = optionalEnum(
    ctx.readField(component.fields, 8),
    RADIUS_TOKENS,
    'Flex.radius'
  );

  const el = ctx.host ?? document.createElement('div');
  el.classList.add('tf-flex');
  el.classList.add(`tf-flex--direction-${direction}`);
  el.classList.add(`tf-flex--gap-${gap}`);
  el.classList.add(`tf-flex--justify-${justify}`);
  el.classList.add(`tf-flex--align-${align}`);
  el.classList.add(`tf-flex--wrap-${wrap}`);
  if (padding) el.classList.add(`tf-flex--padding-${padding}`);
  if (background) el.classList.add(`tf-flex--bg-${background}`);
  if (radius) el.classList.add(`tf-flex--radius-${radius}`);
  applyBoxStyle(el, ctx.readField(component.fields, 9), 'Flex.style');
  applyResponsive(el, ctx.readField(component.fields, 10), ctx, 'Flex');

  for (const childComponent of children) {
    const childEl = ctx.renderChild(childComponent);
    el.appendChild(childEl);
  }
  if ((direction === 'row' || direction === 'row_reverse') && wrap === 'no_wrap') watchCollapse(el, ctx);
  return el;
}

// =============================================================================
// Grid (0x0102)
// =============================================================================

export const GRID_TAG = 0x0102;

const GRID_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7]);

function renderGrid(component, ctx) {
  assertOnlyKnownFields(component.fields, GRID_FIELD_KEYS, 'Grid');
  const columnsRaw = ctx.readField(component.fields, 0);
  const columnsCss = gridTrackToCss(columnsRaw);
  const gap = requireEnum(
    ctx.readField(component.fields, 1),
    SPACINGS,
    'Grid.gap'
  );
  const rowGap = optionalEnum(
    ctx.readField(component.fields, 2),
    SPACINGS,
    'Grid.row_gap'
  );
  const columnGap = optionalEnum(
    ctx.readField(component.fields, 3),
    SPACINGS,
    'Grid.column_gap'
  );
  const childrenRaw = ctx.readField(component.fields, 4);
  const children = childrenRaw === undefined ? [] : requireArray(childrenRaw, 'Grid.children');
  const padding = optionalEnum(
    ctx.readField(component.fields, 5),
    SPACINGS,
    'Grid.padding'
  );
  const alignItems = optionalEnum(
    ctx.readField(component.fields, 6),
    FLEX_ALIGNS,
    'Grid.align_items'
  );

  const el = ctx.host ?? document.createElement('div');
  el.classList.add('tf-grid');
  el.classList.add(`tf-grid--gap-${gap}`);
  if (rowGap) el.classList.add(`tf-grid--row-gap-${rowGap}`);
  if (columnGap) el.classList.add(`tf-grid--col-gap-${columnGap}`);
  if (padding) el.classList.add(`tf-grid--padding-${padding}`);
  if (alignItems) el.classList.add(`tf-grid--align-${alignItems}`);
  // grid-template-columns musi być dynamiczne - semantic tokens nie
  // pokrywają arbitralnego trackingu kolumn. Trzymamy je w inline style
  // jako jedyną dozwoloną drogę; addon nie kontroluje raw CSS poza tym.
  el.style.gridTemplateColumns = columnsCss;
  applyBoxStyle(el, ctx.readField(component.fields, 7), 'Grid.style');

  for (const gridChild of children) {
    const childEl = ctx.renderChild(gridChildComponent(gridChild));
    placeGridChild(childEl, gridChild);
    el.appendChild(childEl);
  }
  return el;
}

// GridChild: 0=component, 1=col_span(u8), 2=row_span(u8), 3=col_start(u8), 4=row_start(u8), 5=align_self, 6=justify_self
const GRID_CHILD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6]);

function gridChildComponent(gridChild) {
  if (!Array.isArray(gridChild)) {
    throw new TypeError('Grid.children entry must be GridChild FieldMap');
  }
  assertOnlyKnownFieldMapKeys(gridChild, GRID_CHILD_KEYS, 'GridChild');
  const component = readFieldMap(gridChild, 0);
  if (!component) throw new TypeError('GridChild.component is required');
  return component;
}

export function gridAxis(start, span) {
  return `${start == null ? 'auto' : start} / span ${span}`;
}

/// Writes where a GridChild puts its child; every property is set or
/// cleared, so a kept child moved to another span shows only the new one.
function placeGridChild(childEl, gridChild) {
  const colSpan = requireU8(readFieldMap(gridChild, 1), 'GridChild.col_span');
  const rowSpan = requireU8(readFieldMap(gridChild, 2), 'GridChild.row_span');
  const colStart = readFieldMap(gridChild, 3);
  const rowStart = readFieldMap(gridChild, 4);
  // One shorthand per axis: setting a longhand start afterwards (even to '')
  // resets the span the shorthand set, and the cell shrinks to one track.
  childEl.style.gridColumn = gridAxis(colStart == null ? null : requireU8(colStart, 'GridChild.col_start'), colSpan);
  childEl.style.gridRow = gridAxis(rowStart == null ? null : requireU8(rowStart, 'GridChild.row_start'), rowSpan);
  const alignSelf = readFieldMap(gridChild, 5);
  childEl.style.alignSelf = alignSelf == null
    ? '' : flexAlignToCss(requireEnum(alignSelf, FLEX_ALIGNS, 'GridChild.align_self'));
  const justifySelf = readFieldMap(gridChild, 6);
  childEl.style.justifySelf = justifySelf == null
    ? '' : flexJustifyToCss(requireEnum(justifySelf, FLEX_JUSTIFIES, 'GridChild.justify_self'));
}

/// Konwertuje `GridTrack` z spec'u (Equal | Explicit) do wartości CSS
/// `grid-template-columns`. Wartość zwracana jest stringiem zwalidowanym
/// - wyłącznie tokeny z whitelist'y `GridCol`, więc bezpieczne do wsadzenia
/// w `style.gridTemplateColumns`.
function gridTrackToCss(track) {
  if (!track || typeof track !== 'object') {
    throw new TypeError('Grid.columns must be GridTrack object');
  }
  if (track.kind === 'equal') {
    assertOnlyKnownObjectKeys(
      track,
      new Set(['kind', 'count']),
      'GridTrack.equal'
    );
    const count = requireU8(track.count, 'GridTrack.equal.count');
    checkLimits('GridTrack.Equal', { count }, 'GridTrack.equal');
    return `repeat(${count}, minmax(0, 1fr))`;
  }
  if (track.kind === 'explicit') {
    assertOnlyKnownObjectKeys(
      track,
      new Set(['kind', 'cols']),
      'GridTrack.explicit'
    );
    const cols = requireArray(track.cols, 'GridTrack.explicit.cols');
    checkLimits('GridTrack.Explicit', { cols }, 'GridTrack.explicit');
    const parts = cols.map((col, i) => gridColToCss(col, `GridTrack.explicit.cols[${i}]`));
    return parts.join(' ');
  }
  throw new TypeError(`GridTrack.kind must be 'equal' or 'explicit', got ${track.kind}`);
}

function gridColToCss(col, ctx) {
  if (!col || typeof col !== 'object') {
    throw new TypeError(`${ctx}: GridCol must be object`);
  }
  // Każdy wariant `GridCol` ma EXACTLY ten zestaw kluczy. Mirror Rust
  // per-variant decoders w `inline.rs` GridCol::decode().
  switch (col.kind) {
    case 'auto':
      assertOnlyKnownObjectKeys(col, new Set(['kind']), `${ctx}.auto`);
      return 'auto';
    case 'fill':
      assertOnlyKnownObjectKeys(col, new Set(['kind']), `${ctx}.fill`);
      return 'minmax(0, 1fr)';
    case 'min_content':
      assertOnlyKnownObjectKeys(col, new Set(['kind']), `${ctx}.min_content`);
      return 'min-content';
    case 'max_content':
      assertOnlyKnownObjectKeys(col, new Set(['kind']), `${ctx}.max_content`);
      return 'max-content';
    case 'fr': {
      assertOnlyKnownObjectKeys(col, new Set(['kind', 'value']), `${ctx}.fr`);
      const v = requireU8(col.value, `${ctx}.fr.value`);
      checkLimits('GridCol.Fr', { value: v }, `${ctx}.fr`);
      return `${v}fr`;
    }
    case 'px': {
      assertOnlyKnownObjectKeys(col, new Set(['kind', 'value']), `${ctx}.px`);
      const v = requireU32(col.value, `${ctx}.px.value`);
      checkLimits('GridCol.Px', { value: v }, `${ctx}.px`);
      return `${v}px`;
    }
    default:
      throw new TypeError(`${ctx}.kind unsupported: ${col.kind}`);
  }
}

function flexAlignToCss(token) {
  // FlexAlign tokens mapowane 1:1 do CSS keyword'ów.
  return token;
}

function flexJustifyToCss(token) {
  // FlexJustify: space_between → space-between itd.
  return token.replace(/_/g, '-');
}

// =============================================================================
// Stack (0x0103)
// =============================================================================

export const STACK_TAG = 0x0103;

const STACK_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6]);

function renderStack(component, ctx) {
  assertOnlyKnownFields(component.fields, STACK_FIELD_KEYS, 'Stack');
  // §3 0x0103: gap defaultuje na "md", align na "stretch" (spec encoder
  // pomija pole jeśli wartość = default; decoder go materializuje).
  const gapRaw = ctx.readField(component.fields, 0);
  const gap = gapRaw === undefined ? 'md' : requireEnum(gapRaw, SPACINGS, 'Stack.gap');
  const alignRaw = ctx.readField(component.fields, 1);
  const align = alignRaw === undefined ? 'stretch' : requireEnum(alignRaw, FLEX_ALIGNS, 'Stack.align');
  const childrenRaw = ctx.readField(component.fields, 2);
  const children = childrenRaw === undefined ? [] : requireArray(childrenRaw, 'Stack.children');
  const padding = optionalEnum(
    ctx.readField(component.fields, 3),
    SPACINGS,
    'Stack.padding'
  );
  // Klucz 4 (justify) opcjonalny - główna (pionowa) oś rozkładu dzieci.
  const justify = optionalEnum(
    ctx.readField(component.fields, 4),
    FLEX_JUSTIFIES,
    'Stack.justify'
  );

  const el = ctx.host ?? document.createElement('div');
  el.classList.add('tf-stack');
  el.classList.add(`tf-stack--gap-${gap}`);
  el.classList.add(`tf-stack--align-${align}`);
  if (padding) el.classList.add(`tf-stack--padding-${padding}`);
  if (justify) el.classList.add(`tf-stack--justify-${justify}`);
  applyBoxStyle(el, ctx.readField(component.fields, 5), 'Stack.style');
  applyResponsive(el, ctx.readField(component.fields, 6), ctx, 'Stack');

  for (const childComponent of children) {
    el.appendChild(ctx.renderChild(childComponent));
  }
  return el;
}

// =============================================================================
// Cluster (0x0104)
// =============================================================================

export const CLUSTER_TAG = 0x0104;

const CLUSTER_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5]);

function renderCluster(component, ctx) {
  assertOnlyKnownFields(component.fields, CLUSTER_FIELD_KEYS, 'Cluster');
  const gap = requireEnum(
    ctx.readField(component.fields, 0),
    SPACINGS,
    'Cluster.gap'
  );
  const align = requireEnum(
    ctx.readField(component.fields, 1),
    FLEX_ALIGNS,
    'Cluster.align'
  );
  const justify = requireEnum(
    ctx.readField(component.fields, 2),
    FLEX_JUSTIFIES,
    'Cluster.justify'
  );
  const childrenRaw = ctx.readField(component.fields, 3);
  const children = childrenRaw === undefined ? [] : requireArray(childrenRaw, 'Cluster.children');
  // Klucz 4 (wrap) opcjonalny - undefined/true zachowuje domyślne zawijanie,
  // false wymusza jeden rząd (np. badge bez zawijania do nowej linii).
  const wrapRaw = ctx.readField(component.fields, 4);
  let wrap = true;
  if (wrapRaw !== undefined) {
    if (typeof wrapRaw !== 'boolean') {
      throw new TypeError(`Cluster.wrap: expected bool, got ${typeof wrapRaw}`);
    }
    wrap = wrapRaw;
  }
  const indicatorRaw = ctx.readField(component.fields, 5);
  if (indicatorRaw != null && typeof indicatorRaw !== 'boolean') {
    throw new TypeError(`Cluster.overflow_indicator: expected bool, got ${typeof indicatorRaw}`);
  }

  const el = ctx.host ?? document.createElement('div');
  el.classList.add('tf-cluster');
  el.classList.add(`tf-cluster--gap-${gap}`);
  el.classList.add(`tf-cluster--align-${align}`);
  el.classList.add(`tf-cluster--justify-${justify}`);
  if (!wrap) el.classList.add('tf-cluster--nowrap');

  for (const childComponent of children) {
    el.appendChild(ctx.renderChild(childComponent));
  }
  if (!wrap) watchCollapse(el, ctx, indicatorRaw === true);
  return el;
}

// =============================================================================
// Split (0x0105)
// =============================================================================

export const SPLIT_TAG = 0x0105;

const SPLIT_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
const SPLIT_ORIENTATIONS = new Set(['horizontal', 'vertical']);
const SPLIT_DIVIDERS = new Set(['handle', 'line', 'none']);
const BREAKPOINTS = new Set(Object.keys(BREAKPOINT_PX));

function requireBool(value, ctx) {
  if (typeof value !== 'boolean') {
    throw new TypeError(`${ctx}: expected bool, got ${typeof value}`);
  }
  return value;
}

function requireSlotName(value, ctx) {
  if (typeof value !== 'string') {
    throw new TypeError(`${ctx}: expected string, got ${JSON.stringify(value)}`);
  }
  return value;
}

/// Converts a `SplitSize` discriminated union (auto / px / percent) to a CSS
/// flex-basis value. Mirrors per-variant key whitelists from the Rust decoder
/// in `inline.rs` (SplitSize::decode), incl. the finite 0.0..=100.0 percent
/// range enforced on the wire.
function splitSizeToBasis(size, ctx) {
  if (!size || typeof size !== 'object' || Array.isArray(size)) {
    throw new TypeError(`${ctx}: SplitSize must be object`);
  }
  switch (size.kind) {
    case 'auto':
      assertOnlyKnownObjectKeys(size, new Set(['kind']), `${ctx}.auto`);
      return 'auto';
    case 'px': {
      assertOnlyKnownObjectKeys(size, new Set(['kind', 'value']), `${ctx}.px`);
      const v = requireU32(size.value, `${ctx}.px.value`);
      return `${v}px`;
    }
    case 'percent': {
      assertOnlyKnownObjectKeys(size, new Set(['kind', 'value']), `${ctx}.percent`);
      const v = size.value;
      if (typeof v !== 'number' || !Number.isFinite(v)) {
        throw new TypeError(`${ctx}.percent.value must be a finite number, got ${v}`);
      }
      checkLimits('SplitSize.Percent', { value: v }, `${ctx}.percent`);
      return `${v}%`;
    }
    default:
      throw new TypeError(`${ctx}.kind must be 'auto'/'px'/'percent', got ${size.kind}`);
  }
}

/// Reads and validates a Split component. Throws on a malformed field.
function parseSplit(component, ctx) {
  assertOnlyKnownFields(component.fields, SPLIT_FIELD_KEYS, 'Split');
  const orientation = requireEnum(
    ctx.readField(component.fields, 0),
    SPLIT_ORIENTATIONS,
    'Split.orientation'
  );
  const primaryBasis = splitSizeToBasis(
    ctx.readField(component.fields, 1),
    'Split.primary_size'
  );
  const minPrimary = requireU32(ctx.readField(component.fields, 2), 'Split.min_primary');
  const maxPrimary = requireU32(ctx.readField(component.fields, 3), 'Split.max_primary');
  const resizable = requireBool(ctx.readField(component.fields, 4), 'Split.resizable');
  const primarySlot = requireSlotName(ctx.readField(component.fields, 5), 'Split.primary_slot');
  const secondarySlot = requireSlotName(ctx.readField(component.fields, 6), 'Split.secondary_slot');
  checkLimits('Split', {
    min_primary: minPrimary,
    max_primary: maxPrimary,
    primary_slot: primarySlot,
    secondary_slot: secondarySlot,
  });
  const collapseBelowRaw = ctx.readField(component.fields, 7);
  const collapseBelow = collapseBelowRaw === undefined || collapseBelowRaw === null
    ? null
    : requireEnum(collapseBelowRaw, BREAKPOINTS, 'Split.collapse_below');
  const dividerModeRaw = ctx.readField(component.fields, 8);
  const dividerMode = dividerModeRaw === undefined || dividerModeRaw === null
    ? 'handle'
    : requireEnum(dividerModeRaw, SPLIT_DIVIDERS, 'Split.divider');
  const growRaw = ctx.readField(component.fields, 9);
  let grow = false;
  if (growRaw !== undefined && growRaw !== null) {
    if (typeof growRaw !== 'boolean') {
      throw new TypeError(`Split.grow: expected bool, got ${typeof growRaw}`);
    }
    grow = growRaw;
  }
  const sizePathRaw = ctx.readField(component.fields, 10);
  let sizePath = null;
  if (sizePathRaw !== undefined && sizePathRaw !== null) {
    if (!Array.isArray(sizePathRaw)) {
      throw new TypeError('Split.size_path: expected StatePath');
    }
    // Only `__ui`: a dragged size is view state, and `__draft` is form data
    // the server may also write.
    const root = sizePathRaw[0];
    if (sizePathRaw.length < 2 || !root || root.kind !== 'key' || root.value !== '__ui') {
      throw new TypeError('Split.size_path must be a client-owned path (__ui)');
    }
    sizePath = sizePathRaw;
  }
  return {
    orientation,
    primaryBasis,
    minPrimary,
    maxPrimary,
    // A hidden divider has no drag hit-area, so `none` also disables resize.
    canResize: resizable && dividerMode !== 'none',
    primarySlot,
    secondarySlot,
    collapseBelow,
    dividerMode,
    grow,
    sizePath,
  };
}

/// A stored size that is not a valid SplitSize is ignored (the declared
/// `primary_size` applies) rather than breaking the panel: `__ui` comes from
/// the client and from persisted storage, not from a validated wire message.
function storedSplitBasis(value) {
  if (value == null) return null;
  try {
    return splitSizeToBasis(value, 'Split.size_path value');
  } catch {
    return null;
  }
}

// Split element -> controller ({ update(component) -> bool }).
const SPLIT_CONTROLLERS = new WeakMap();

export function renderSplit(component, ctx) {
  let cfg = parseSplit(component, ctx);

  const horizontal = cfg.orientation === 'horizontal';
  const el = document.createElement('div');
  el.classList.add('tf-split');
  el.classList.add(`tf-split--${cfg.orientation}`);
  el.classList.add(`tf-split--divider-${cfg.dividerMode}`);

  const primary = document.createElement('div');
  primary.classList.add('tf-split__pane', 'tf-split__pane--primary');
  primary.setAttribute('data-slot-id', cfg.primarySlot);

  const divider = document.createElement('div');
  divider.classList.add('tf-split__divider');
  divider.setAttribute('role', 'separator');
  // ARIA orientation describes the divider line itself: a horizontal split
  // (panes side by side) has a vertical divider, and vice versa.
  divider.setAttribute('aria-orientation', horizontal ? 'vertical' : 'horizontal');

  const secondary = document.createElement('div');
  secondary.classList.add('tf-split__pane', 'tf-split__pane--secondary');
  secondary.setAttribute('data-slot-id', cfg.secondarySlot);

  if (cfg.collapseBelow !== null) {
    // Container-query collapse: below the breakpoint the split stacks as a
    // column (primary above secondary) and the divider disappears (no drag
    // resize in stacked mode). The inline flex-basis/min/max sizing set above
    // needs `!important` to lose to the stacked layout, mirroring
    // applyResponsive's inline-vs-@container contract. A vertical split is
    // already a column, so only the divider rule applies there.
    const px = BREAKPOINT_PX[cfg.collapseBelow];
    const decls = [];
    if (horizontal) {
      decls.push(`{flex-direction:column !important}`);
      decls.push(
        ` > .tf-split__pane{flex-basis:auto !important;min-width:0 !important;` +
        `max-width:none !important;width:100% !important}`
      );
      // Cap the stacked primary like the global 720px fallback does, so a
      // fixed-basis list pane cannot push the secondary pane off-screen.
      decls.push(` > .tf-split__pane--primary{max-height:45vh !important}`);
    }
    decls.push(` > .tf-split__divider{display:none !important}`);
    const canonical = `split-collapse:${cfg.orientation}:${px}`;
    const hash = fnv1aHex(canonical);
    el.setAttribute('data-split-collapse', hash);
    const sel = `[data-split-collapse="${hash}"]`;
    const cssText = `@container addon (max-width: ${px}px){${decls
      .map((d) => `${sel}${d}`)
      .join('')}}\n`;
    injectResponsiveCss(hash, cssText);
  }

  // Data-driven sizing goes inline: flex-basis from the stored size or
  // SplitSize, and the px clamp from min/max_primary. Structural flex layout
  // comes from the .tf-split* classes.
  const applySize = () => {
    const stored = cfg.sizePath ? storedSplitBasis(ctx.store.read(cfg.sizePath)) : null;
    primary.style.flexBasis = stored ?? cfg.primaryBasis;
  };
  const applyConfig = () => {
    el.classList.toggle('tf-split--resizable', cfg.canResize);
    // Self-as-flex-child (Split.grow): take the leftover space of the flex
    // parent so the panes get a real height/width to fill. Basis stays `auto`
    // (unlike Box.grow): a stacked/collapsed split must keep its content
    // height when the parent shrinks to fit-content.
    el.style.flexGrow = cfg.grow ? '1' : '';
    if (horizontal) {
      primary.style.minWidth = `${cfg.minPrimary}px`;
      primary.style.maxWidth = `${cfg.maxPrimary}px`;
    } else {
      primary.style.minHeight = `${cfg.minPrimary}px`;
      primary.style.maxHeight = `${cfg.maxPrimary}px`;
    }
    divider.setAttribute('aria-valuemin', String(cfg.minPrimary));
    divider.setAttribute('aria-valuemax', String(cfg.maxPrimary));
    if (cfg.canResize) divider.setAttribute('tabindex', '0');
    else divider.removeAttribute('tabindex');
    applySize();
  };

  // The size subscription follows `size_path`, which an update may change.
  const sizeScope = createCleanupScope();
  const bindSize = () => {
    sizeScope.dispose();
    if (cfg.sizePath) sizeScope.add(ctx.store.subscribe(cfg.sizePath, applySize));
  };
  applyConfig();
  bindSize();
  ctx.registerCleanup(() => sizeScope.dispose());

  // The dragged size is view state: it is written to `size_path` once, when
  // the drag ends, as a local SetState - no round trip to the addon.
  const commitSize = (px) => {
    if (!cfg.sizePath) return;
    ctx.runLocal(localSetState(cfg.sizePath, { kind: 'px', value: Math.round(px) }), null);
  };
  const clamp = (v) => Math.min(cfg.maxPrimary, Math.max(cfg.minPrimary, v));

  // Pointer-drag resize: move/up listeners live on document so the drag
  // survives the pointer leaving the divider. A move only writes a style
  // (the one layout read happens on pointerdown), so dragging never forces
  // a synchronous layout.
  let drag = null;
  const onPointerDown = (e) => {
    if (!cfg.canResize) return;
    const rect = primary.getBoundingClientRect();
    drag = {
      startCoord: horizontal ? e.clientX : e.clientY,
      startSize: horizontal ? rect.width : rect.height,
      size: null,
    };
    if (typeof divider.setPointerCapture === 'function' && e.pointerId != null) {
      try { divider.setPointerCapture(e.pointerId); } catch {}
    }
    if (typeof e.preventDefault === 'function') e.preventDefault();
  };
  const onPointerMove = (e) => {
    if (!drag) return;
    const coord = horizontal ? e.clientX : e.clientY;
    drag.size = Math.round(clamp(drag.startSize + (coord - drag.startCoord)));
    primary.style.flexBasis = `${drag.size}px`;
    divider.setAttribute('aria-valuenow', String(drag.size));
  };
  const onPointerUp = () => {
    const done = drag;
    drag = null;
    if (done && done.size != null) commitSize(done.size);
  };
  // Keyboard resize for the focusable separator: arrows move by 16 px.
  const onKeyDown = (e) => {
    if (!cfg.canResize) return;
    const back = horizontal ? 'ArrowLeft' : 'ArrowUp';
    const fwd = horizontal ? 'ArrowRight' : 'ArrowDown';
    if (e.key !== back && e.key !== fwd) return;
    e.preventDefault();
    const rect = primary.getBoundingClientRect();
    const current = horizontal ? rect.width : rect.height;
    const next = Math.round(clamp(current + (e.key === fwd ? 16 : -16)));
    primary.style.flexBasis = `${next}px`;
    divider.setAttribute('aria-valuenow', String(next));
    commitSize(next);
  };
  divider.addEventListener('pointerdown', onPointerDown);
  divider.addEventListener('keydown', onKeyDown);
  ctx.effect(() => {
    document.addEventListener('pointermove', onPointerMove);
    document.addEventListener('pointerup', onPointerUp);
    document.addEventListener('pointercancel', onPointerUp);
  });
  ctx.registerCleanup(() => {
    divider.removeEventListener('pointerdown', onPointerDown);
    divider.removeEventListener('keydown', onKeyDown);
    document.removeEventListener('pointermove', onPointerMove);
    document.removeEventListener('pointerup', onPointerUp);
    document.removeEventListener('pointercancel', onPointerUp);
  });

  el.appendChild(primary);
  el.appendChild(divider);
  el.appendChild(secondary);

  SPLIT_CONTROLLERS.set(el, {
    // Orientation, slots, divider mode and collapse rule shape the DOM and
    // the injected CSS, so changing them needs a new element. Sizes, limits,
    // resizability, grow and the size path are patched in place - the panes
    // (and the slot content in them) stay.
    update(next) {
      const nextCfg = parseSplit(next, ctx);
      if (nextCfg.orientation !== cfg.orientation
        || nextCfg.primarySlot !== cfg.primarySlot
        || nextCfg.secondarySlot !== cfg.secondarySlot
        || nextCfg.dividerMode !== cfg.dividerMode
        || nextCfg.collapseBelow !== cfg.collapseBelow) {
        return false;
      }
      const pathChanged = jsonKey(nextCfg.sizePath) !== jsonKey(cfg.sizePath);
      cfg = nextCfg;
      applyConfig();
      if (pathChanged) bindSize();
      return true;
    },
  });
  return el;
}

function updateSplit(_prev, next, el) {
  const controller = SPLIT_CONTROLLERS.get(el);
  return controller ? controller.update(next) : false;
}

// =============================================================================
// collapse_priority - a single non-wrapping row gives children up for room
// =============================================================================

const collapsePriority = (child) => Number(child.getAttribute('data-collapse-priority')) || 0;
const overflowRows = new WeakMap();

/// Keeps a one-row container (Cluster wrap=false, Flex row nowrap, Box row)
/// free of overflow by hiding children that carry `Box.collapse_priority`,
/// highest number first and equal numbers together, and showing them again
/// when the row has room. Every pass starts from all children shown, so a
/// wider row gets them back without remembering what was hidden. A row fits
/// when it does not overflow and no shown child is narrower than its content.
/// With `indicator` (Cluster.overflow_indicator) a "+N" chip ends the row
/// while something is hidden; its width counts as part of the row, and it
/// opens a panel holding the hidden children themselves, so their handlers
/// keep working. Planning needs to see each control in its original place,
/// even while the panel is open. Only a structural commit restores the row.
function watchCollapse(el, ctx, indicator = false) {
  if (typeof globalThis.ResizeObserver !== 'function') return;
  let frame = 0;
  let chip = null;
  let panel = null;
  let moved = [];
  // Flex children shrink below their content before the row itself
  // overflows, so a squeezed child counts as "does not fit" too.
  const fits = () => el.scrollWidth <= el.clientWidth + 1
    && [...el.children].every((c) => c.hidden || c.classList.contains('tf-collapsed')
      || c.scrollWidth <= c.clientWidth + 1);
  const setChipCount = (n) => {
    setAttr(chip, 'label', `+${n}`);
    setAttr(chip, 'data-aria-label', I18n.t('components.collapse_more', { count: n }));
  };
  const ensureChip = () => {
    if (chip) return;
    chip = document.createElement('tf-button');
    chip.className = 'tf-collapse-chip';
    chip.setAttribute('variant', 'ghost');
    chip.setAttribute('size', 'sm');
    // A non-modal panel of the row's own controls, not a menu of commands.
    chip.setAttribute('data-haspopup', 'dialog');
    chip.setAttribute('data-expanded', 'false');
    chip.addEventListener('click', (e) => {
      e.stopPropagation();
      if (panel) closePanel(); else openPanel();
    });
    el.appendChild(chip);
  };
  const dropChip = () => {
    chip?.remove();
    chip = null;
  };
  // Our own changes (chip, panel, moved children) are not news to the row:
  // their records are dropped, or every pass would schedule the next one.
  const settle = () => { mutations.takeRecords(); };
  const layout = () => {
    frame = 0;
    if (panel) return;
    const candidates = [];
    for (const child of el.children) {
      // Reconciliation can clear the priority of a previously collapsed box.
      child.classList.toggle('tf-collapsed', false);
      if (collapsePriority(child) > 0) candidates.push(child);
    }
    if (chip && !chip.hidden) chip.hidden = true;
    if (candidates.length === 0) {
      resize?.disconnect();
      resize = null;
      watchChildren();
      return;
    }
    if (fits()) { settle(); return; }
    // Only a child that takes part in the row can be given up for room: one
    // hidden by its own visibility (an unused tag slot) is neither collapsed
    // nor counted in "+N".
    const kids = candidates.filter((c) => !c.hidden && getComputedStyle(c).display !== 'none');
    const levels = [...new Set(kids.map(collapsePriority))].sort((a, b) => b - a);
    let hidden = 0;
    for (const level of levels) {
      for (const k of kids) {
        if (collapsePriority(k) !== level) continue;
        k.classList.add('tf-collapsed');
        hidden += 1;
      }
      if (indicator) { ensureChip(); setAttr(chip, 'hidden', false); setChipCount(hidden); }
      if (fits()) break;
    }
    settle();
  };
  const schedule = () => { if (!frame) frame = requestAnimationFrame(layout); };

  const onDocPointer = (e) => {
    if (!e.composedPath().some((n) => n === panel || n === chip)) closePanel();
  };
  const onDocKey = (e) => {
    if (e.key !== 'Escape') return;
    e.stopPropagation();
    closePanel();
    chip?.querySelector('button')?.focus();
  };
  function openPanel() {
    const hiddenKids = [...el.children].filter((c) => c.classList.contains('tf-collapsed'));
    if (hiddenKids.length === 0) return;
    panel = document.createElement('div');
    panel.className = 'tf-collapse-panel';
    panel.setAttribute('role', 'dialog');
    panel.setAttribute('aria-label', I18n.t('components.collapse_panel', { count: hiddenKids.length }));
    moved = hiddenKids.map((k) => {
      const mark = document.createComment('collapsed');
      k.replaceWith(mark);
      k.classList.remove('tf-collapsed');
      panel.appendChild(k);
      return { k, mark };
    });
    // Right after the chip, so Tab goes from the chip into the panel.
    el.appendChild(panel);
    const r = chip.getBoundingClientRect();
    panel.style.top = `${Math.round(r.bottom + 6)}px`;
    panel.style.left = `${Math.round(Math.max(8, Math.min(r.right - panel.offsetWidth, window.innerWidth - panel.offsetWidth - 8)))}px`;
    setAttr(chip, 'data-expanded', 'true');
    settle();
    document.addEventListener('pointerdown', onDocPointer, true);
    document.addEventListener('keydown', onDocKey, true);
  }
  function closePanel() {
    if (!panel) return;
    document.removeEventListener('pointerdown', onDocPointer, true);
    document.removeEventListener('keydown', onDocKey, true);
    for (const { k, mark } of moved) {
      k.classList.add('tf-collapsed');
      mark.replaceWith(k);
    }
    moved = [];
    panel.remove();
    panel = null;
    setAttr(chip, 'data-expanded', 'false');
    schedule();
  }

  if (indicator) {
    overflowRows.set(el, {
      children() {
        if (!chip) return Array.from(el.children);
        const held = new Map(moved.map(({ mark, k }) => [mark, k]));
        return Array.from(el.childNodes, (n) => held.get(n) ?? n)
          .filter((n) => n.nodeType === 1 && n !== chip && n !== panel);
      },
      beforePlace() {
        closePanel();
        dropChip();
        schedule();
      },
    });
  }

  let resize = null;
  let mutations = null;
  // Only a direct Box can acquire a collapse priority. Ordinary rows have
  // no reason to measure on resize or observe text edits in their subtree.
  function watchChildren() {
    mutations.disconnect();
    const boxes = Array.from(el.children).filter((child) => child.classList.contains('tf-box'));
    if (!boxes.some((box) => collapsePriority(box) > 0)) {
      mutations.observe(el, { childList: true });
      for (const box of boxes) mutations.observe(box, { attributeFilter: ['data-collapse-priority'] });
      return;
    }
    mutations.observe(el, {
      childList: true, subtree: true, characterData: true,
      attributeFilter: ['data-collapse-priority', 'hidden'],
    });
    resize = new ResizeObserver(schedule);
    resize.observe(el);
    schedule();
  }
  ctx.effect(() => {
    mutations = new MutationObserver(() => {
      if (resize) schedule();
      else watchChildren();
    });
    watchChildren();
  });
  ctx.registerCleanup(() => {
    if (indicator) overflowRows.delete(el);
    resize?.disconnect();
    mutations?.disconnect();
    closePanel();
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    dropChip();
    for (const k of el.children) k.classList.toggle('tf-collapsed', false);
  });
}

// =============================================================================
// Box (0x0115)
// =============================================================================

export const BOX_TAG = 0x0115;

const BOX_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

// DimensionToken → CSS length. parseDimensionToken zwraca string-kind dla
// wariantów jednostkowych (auto/full/fit_content) i gotowy CSS dla wartości.
function boxDimensionToCss(raw, ctx) {
  const t = parseDimensionToken(raw, ctx);
  if (t === 'full') return '100%';
  if (t === 'auto') return 'auto';
  if (t === 'fit_content') return 'fit-content';
  return t;
}

function renderBox(component, ctx) {
  assertOnlyKnownFields(component.fields, BOX_FIELD_KEYS, 'Box');
  // Wszystkie pola opcjonalne - pusty Box to przezroczysty div.
  const widthRaw = ctx.readField(component.fields, 0);
  const widthCss = widthRaw === undefined
    ? null : boxDimensionToCss(widthRaw, 'Box.width');
  const growRaw = ctx.readField(component.fields, 1);
  let grow = false;
  if (growRaw !== undefined) {
    if (typeof growRaw !== 'boolean') {
      throw new TypeError(`Box.grow: expected bool, got ${typeof growRaw}`);
    }
    grow = growRaw;
  }
  const alignSelf = optionalEnum(
    ctx.readField(component.fields, 2),
    FLEX_ALIGNS,
    'Box.align_self'
  );
  const padding = optionalEnum(
    ctx.readField(component.fields, 3),
    SPACINGS,
    'Box.padding'
  );
  const margin = optionalEnum(
    ctx.readField(component.fields, 4),
    SPACINGS,
    'Box.margin'
  );
  const childrenRaw = ctx.readField(component.fields, 5);
  const children = childrenRaw === undefined ? [] : requireArray(childrenRaw, 'Box.children');
  // Keys 7-10: simple flex behavior for children - any of them enables
  // display:flex (mirror of Rust Box.direction/gap/align/justify).
  const direction = optionalEnum(
    ctx.readField(component.fields, 7),
    FLEX_DIRECTIONS,
    'Box.direction'
  );
  const gap = optionalEnum(
    ctx.readField(component.fields, 8),
    SPACINGS,
    'Box.gap'
  );
  const align = optionalEnum(
    ctx.readField(component.fields, 9),
    FLEX_ALIGNS,
    'Box.align'
  );
  const justify = optionalEnum(
    ctx.readField(component.fields, 10),
    FLEX_JUSTIFIES,
    'Box.justify'
  );
  const priorityRaw = ctx.readField(component.fields, 12);
  const priority = priorityRaw == null ? 0 : requireU8(priorityRaw, 'Box.collapse_priority');

  const el = ctx.host ?? document.createElement('div');
  el.classList.add('tf-box');
  if (priority > 0) el.setAttribute('data-collapse-priority', String(priority));
  if (widthCss != null) el.style.width = widthCss;
  // grow=true → `flex: 1 1 0` (grow + basis 0), not just flex-grow. With the
  // default `flex-basis: auto`, siblings size from their content first, so two
  // grow children with different content end up unequal. Basis 0 makes them
  // split the free space equally regardless of content (design-system "fill").
  if (grow) { el.style.flexGrow = '1'; el.style.flexBasis = '0'; }
  el.classList.toggle('tf-box--grow', grow);
  if (alignSelf) el.style.alignSelf = flexAlignToCss(alignSelf);
  if (padding) el.classList.add(`tf-box--padding-${padding}`);
  if (margin) el.classList.add(`tf-box--margin-${margin}`);
  if (direction || gap || align || justify) {
    el.style.display = 'flex';
    el.style.flexDirection = direction ? direction.replace(/_/g, '-') : 'row';
    if (gap) el.style.gap = `var(--tf-space-${gap})`;
    if (align) el.style.alignItems = flexAlignToCss(align);
    if (justify) el.style.justifyContent = flexJustifyToCss(justify);
  }
  applyBoxStyle(el, ctx.readField(component.fields, 6), 'Box.style');
  applyResponsive(el, ctx.readField(component.fields, 11), ctx, 'Box');

  for (const childComponent of children) {
    el.appendChild(ctx.renderChild(childComponent));
  }
  if (direction === 'row' || direction === 'row_reverse') watchCollapse(el, ctx);
  return el;
}

// =============================================================================
// Rejestracja
// =============================================================================

export const updateFlex = containerUpdater(5);
export const updateStack = containerUpdater(2);
export const updateCluster = containerUpdater(3, {
  children: (el) => overflowRows.get(el)?.children() ?? Array.from(el.children),
  beforePlace: (el) => overflowRows.get(el)?.beforePlace(),
});
export const updateBox = containerUpdater(5);
export const updateGrid = containerUpdater(4, { component: gridChildComponent, place: placeGridChild });
export { updateSplit };

export function registerLayoutContainersRenderers() {
  if (!lookupComponentRenderer(FLEX_TAG)) registerComponentRenderer(FLEX_TAG, renderFlex);
  if (!lookupComponentRenderer(GRID_TAG)) registerComponentRenderer(GRID_TAG, renderGrid);
  if (!lookupComponentRenderer(STACK_TAG)) registerComponentRenderer(STACK_TAG, renderStack);
  if (!lookupComponentRenderer(CLUSTER_TAG)) registerComponentRenderer(CLUSTER_TAG, renderCluster);
  if (!lookupComponentRenderer(SPLIT_TAG)) registerComponentRenderer(SPLIT_TAG, renderSplit);
  if (!lookupComponentRenderer(BOX_TAG)) registerComponentRenderer(BOX_TAG, renderBox);
  if (!lookupComponentUpdater(FLEX_TAG)) registerComponentUpdater(FLEX_TAG, updateFlex);
  if (!lookupComponentUpdater(STACK_TAG)) registerComponentUpdater(STACK_TAG, updateStack);
  if (!lookupComponentUpdater(CLUSTER_TAG)) registerComponentUpdater(CLUSTER_TAG, updateCluster);
  if (!lookupComponentUpdater(SPLIT_TAG)) registerComponentUpdater(SPLIT_TAG, updateSplit);
  if (!lookupComponentUpdater(BOX_TAG)) registerComponentUpdater(BOX_TAG, updateBox);
  if (!lookupComponentUpdater(GRID_TAG)) registerComponentUpdater(GRID_TAG, updateGrid);
}
