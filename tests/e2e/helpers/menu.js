// =============================================================================
// File: tests/e2e/helpers/menu.js
// Description: The menu of the dashboard (tentaflow-view/src/frame.rs) the way a
//              person uses it: an entry in a closed part is reached by opening
//              the part, and on a phone the whole menu is opened first. It stands
//              in a shadow tree, which the locators of Playwright look into.
// Example: await openFromMenu(page, 'flows');
//          await openFromMenu(page, addonRoute(addonId));
// =============================================================================

const { expect } = require('@playwright/test');

/** The panel application of an addon instance, as the menu addresses it. */
const addonRoute = (addonId) => `addon-app?addonId=${encodeURIComponent(addonId)}&`;

const menu = (page) => page.locator('.tv-side');

/** The entry whose address is `route`, or begins with it when it ends with `&`. */
const menuEntry = (page, route) => menu(page).locator(route.endsWith('&') ? `.tv-side__one[data-to^="${route}"]` : `.tv-side__one[data-to="${route}"]`);

const isSmall = async (page) => (await page.locator('.tv-program').getAttribute('class')).includes('is-small');

/** The button that leaves only the pictures of the menu, and back. */
const toggleMenu = (page) => menu(page).locator('.tv-side__head button').click();

const menuWidth = async (page) => Math.round((await menu(page).boundingBox()).width);

async function openFromMenu(page, route) {
  const phone = page.locator('.tv-topbar button').first();
  await expect(phone.or(menu(page)).first()).toBeVisible({ timeout: 15_000 });
  if (await phone.isVisible()) await phone.click();
  const entry = menuEntry(page, route);
  await expect(entry).toHaveCount(1, { timeout: 15_000 });
  const part = menu(page).locator('.tv-side__group').filter({ has: entry }).locator('.tv-side__part');
  if (await part.getAttribute('aria-expanded') === 'false') {
    await part.click();
    // With only the pictures shown, the part opens beside the menu.
    if (await isSmall(page)) return page.locator(`.tv-item[data-to${route.endsWith('&') ? '^' : ''}="${route}"]`).click();
  }
  return entry.click();
}

module.exports = { addonRoute, isSmall, menu, menuEntry, menuWidth, openFromMenu, toggleMenu };
