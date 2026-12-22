// ============ File: session-rights.js - Tells open screens when the organization or the rights of the signed-in person change. ============

import { ApiBinary } from '../protocol/api-binary-shim.js';
import { followClient } from '../protocol/follow-client.js';

const shown = new Set();
let following = false;

/// Whether `me`, as `authMeRequest` answers, has `right` in its organization.
export const holds = (me, right) => !!me?.orgId && (me.orgPermissions ?? []).includes(right);

/// One that hears of a change may take others off the screen, so each is looked at in its turn.
function* living() {
  for (const entry of [...shown]) {
    if (entry.host.isConnected) yield entry;
    else shown.delete(entry);
  }
}

function tell(me) {
  for (const entry of living()) {
    const before = entry.me;
    entry.me = me;
    const moved = (before?.orgId ?? null) !== (me.orgId ?? null);
    if (moved || !entry.rights || entry.rights.some((right) => holds(before, right) !== holds(me, right))) entry.changed(me);
  }
}

function follow() {
  if (following) return;
  following = true;
  followClient((client) => client.addUnsolicitedListener(({ body }) => {
    if (body?._variant === 'AuthMeResponseBody') tell(body);
    // `me` does not name rights inside an application, so only who asked for any change is told.
    if (body?._variant === 'AddonPermissionChangedEventBody') {
      for (const { rights, me, changed } of living()) if (!rights) changed(me);
    }
  }));
  // A change made while the connection was down was told to nobody.
  let missed = false;
  ApiBinary.onLifecycle(({ type }) => {
    if (type === 'disconnected') missed = true;
    if (type !== 'open' || !missed) return;
    missed = false;
    ApiBinary.one('authMeRequest').then(tell, ({ code }) => {
      // The account was closed meanwhile: the connection is back without a session.
      if (code === 'AuthRequired') tell({ orgId: null, orgPermissions: [] });
      else missed = true;
    });
  });
}

/// Calls `changed(me)` for as long as `host` is on the screen, each time one of `rights` is granted
/// or withdrawn or the organization becomes another one; `null` stands for any right, also one to a
/// project or inside an application, which `me` does not name. `me` is the answer `host` was drawn for.
export function whileShown(host, me, rights, changed) {
  for (const entry of shown) if (!entry.host.isConnected) shown.delete(entry);
  shown.add({ host, me, rights, changed });
  follow();
}
