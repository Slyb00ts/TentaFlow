// =============================================================================
// File: modules/org-structure/handover-nav.js
// Description: The one way into the handover screen "Do przekazania" from any
//   place - the profile and the member removal of a project. The screen is a mode of the
//   structure screen, addressed by the route parameters below, so every
//   entry is a plain navigation: the address is shareable, the back button
//   works, and a draft of the edit mode is asked about before it is left.
// =============================================================================

import { Router } from '/js/router.js';

/** Opens the screen for `userId`: the work in one project they leave, or without `projectId` all of it for an absence. */
export function openHandover({ userId, projectId = null }) {
  const params = { tab: 'covers', handover: userId };
  if (projectId) params.project = projectId;
  return Router.navigate('org-structure', params);
}

/** The screen's target from route parameters, or null when they do not ask for it. */
export function handoverTarget(params) {
  const userId = String(params?.handover ?? '');
  if (!userId) return null;
  return { userId, projectId: params?.project ? String(params.project) : null };
}
