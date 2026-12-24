// =============================================================================
// File: modules/profile.js - The person's own page: who they are here (from
// AuthMeRequest), the code from their phone and their absences.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { sessionRole } from '/js/lib/ready-roles.js';
import { byId, escapeHtml, toast } from '/js/utils.js';
import { userIdText } from '/js/modules/org-structure/user-id.js';
import { mountSecondFactor } from '/js/modules/profile/second-factor.js';

function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

let disposeCover = null;

const ProfileScreen = {
  render() {
    return `
      <div class="page-header">
        <div>
          <h1>${sprite('user')} ${escapeHtml(I18n.t('profile.title'))}</h1>
          <div class="sub">${escapeHtml(I18n.t('profile.subtitle'))}</div>
        </div>
      </div>
      <div class="card" id="profile-card"><div class="empty-state-small">${escapeHtml(I18n.t('profile.loading'))}</div></div>
      <div id="profile-second-factor"></div>
      <div id="profile-org-cover"></div>`;
  },
  async mount() {
    mountSecondFactor(byId('profile-second-factor'));
    // Absences and deputies belong to the org structure; a failure there must not cost the profile its card.
    import('/js/modules/org-structure/profile-cover.js')
      .then((m) => m.mountProfileCover(byId('profile-org-cover')))
      .then((dispose) => { disposeCover = dispose; })
      .catch(() => {});
    try {
      const me = await ApiBinary.one('authMeRequest');
      const card = byId('profile-card');
      const initials = (me?.username ?? '?').slice(0, 2).toUpperCase();
      card.innerHTML = `
        <div class="profile-header">
          <div class="profile-avatar">${escapeHtml(initials)}</div>
          <div class="profile-identity">
            <div class="profile-name">${escapeHtml(me?.username ?? '-')}</div>
            <div class="profile-role">${escapeHtml(sessionRole(me))}</div>
          </div>
        </div>
        <div class="form-row"><span class="label">${escapeHtml(I18n.t('profile.username'))}</span><div>${escapeHtml(me?.username ?? '-')}</div></div>
        <div class="form-row"><span class="label">${escapeHtml(I18n.t('profile.role'))}</span><div>${escapeHtml(sessionRole(me))}</div></div>
        ${me?.userId ? `<div class="form-row"><span class="label">${escapeHtml(I18n.t('profile.user_id'))}</span><div><code>${escapeHtml(userIdText(me.userId))}</code></div></div>` : ''}
      `;
    } catch (err) {
      toast(`${I18n.t('profile.load_error')}: ${err.message}`, 'error');
    }
  },
  unmount() {
    disposeCover?.();
    disposeCover = null;
  },
};

export default ProfileScreen;
