// =============================================================================
// File: sdk-runtime/display-guard.js - error boundary of a component after its render
// Purpose: a rendered component keeps running code later - store and
//          collection subscribers, effects, updaters. A value Core accepted
//          and only this renderer cannot show (DisplayError) thrown there
//          must degrade that component to its placeholder, like one thrown
//          by the render itself, instead of failing a commit or a flush.
//          The renderer pushes the component's guard while it renders or
//          updates; every callback registered meanwhile is wrapped once,
//          where it is registered (`guarded`), and keeps that guard.
// Example: store.subscribe(path, cb) stores guarded(cb), so a DisplayError of
//          cb replaces the component that registered it, and nothing else.
// =============================================================================

import { DisplayError } from './ui-limits.js';

const GUARDS = [];

/// Runs `fn` with `guard` as the component whose callbacks get registered.
/// `guard.degrade(err)` returns true when it took the error over.
export function withGuard(guard, fn) {
  GUARDS.push(guard);
  try {
    return fn();
  } finally {
    GUARDS.pop();
  }
}

/// `fn` bound to the guard of the component registering it now; `fn` itself
/// when no component renders. Marks set on `fn` (own symbol properties, such
/// as a planned subscriber's) carry over to the wrapper.
export function guarded(fn) {
  const guard = GUARDS.at(-1);
  if (!guard) return fn;
  const wrapped = function guardedCallback(...args) {
    GUARDS.push(guard);
    try {
      return fn.apply(this, args);
    } catch (err) {
      if (err instanceof DisplayError && guard.degrade(err)) return undefined;
      throw err;
    } finally {
      GUARDS.pop();
    }
  };
  for (const key of Object.getOwnPropertySymbols(fn)) wrapped[key] = fn[key];
  return wrapped;
}

const PLANNED = Symbol('planned subscriber');

/// Marks `fn` as a subscriber that plans inside a commit: a state or
/// collection change runs it at once, at the position of the member that
/// made the change, instead of as the commit's effect.
export function plannedSubscriber(fn) {
  fn[PLANNED] = true;
  return fn;
}

export function isPlanned(fn) {
  return fn[PLANNED] === true;
}
