// =============================================================================
// File: tests/e2e/helpers/auth.js
// Description: Browser login helper for UI e2e tests. Drives the actual way in
//              (tentaflow-console/src/entry.rs) via Playwright, so the JWT lands
//              in localStorage the same way a real user would have it.
// =============================================================================

const { baseUrl } = require('./spawn');

// A node that has never been logged into refuses every call but the password
// change (`user_accounts.must_change_password`, the migration default), so the
// sign-in asks for a new password first and the shell never appears. The rotated value is remembered per node+user because one worker
// runs several spec files, each against its own freshly created node: reusing
// one file's rotation on another file's node would fail its first login.
const rotatedPasswords = new Map();

function rotationKey(port, username) {
  return `${port ?? 'default'}:${username}`;
}

// The core spends a per-username budget of 10 logins per 60 s
// (`auth::rate_limit`, "too many login attempts, retry in a minute"), and a
// spec file runs its tests sequentially in one worker against one node, so a
// suite with more than ten tests logs in faster than the product allows. The
// surplus login is refused, the shell never appears, and the failure looks
// like a screen that does not render. Spend the budget deliberately instead:
// hold a login until the window has room for it.
const LOGIN_WINDOW_MS = 60_000;
const MAX_LOGINS_PER_WINDOW = 10;
// The rotation signs in a second time after changing the password (that change
// is charged to a different bucket, `password:<user>`, so only the sign-in
// counts here), and whether a node needs rotating is known only after the
// first submit. Keep one attempt in hand so that second submit always fits.
const LOGIN_ATTEMPT_RESERVE = 1;
const loginAttempts = new Map();

// A worker can replace a test node with an empty database on the same
// port. Only the fixture that creates that database knows this happened.
// A restart of the existing database must retain its rotated logins.
function resetFreshNodeLogins(port) {
  const prefix = rotationKey(port, '');
  for (const cache of [rotatedPasswords, loginAttempts]) {
    for (const key of cache.keys()) {
      if (key.startsWith(prefix)) cache.delete(key);
    }
  }
}

function recordLoginAttempt(key) {
  const now = Date.now();
  const recent = (loginAttempts.get(key) ?? []).filter((t) => now - t < LOGIN_WINDOW_MS);
  recent.push(now);
  loginAttempts.set(key, recent);
}

async function awaitLoginBudget(key) {
  for (;;) {
    const now = Date.now();
    const recent = (loginAttempts.get(key) ?? []).filter((t) => now - t < LOGIN_WINDOW_MS);
    loginAttempts.set(key, recent);
    if (recent.length < MAX_LOGINS_PER_WINDOW - LOGIN_ATTEMPT_RESERVE) return;
    await new Promise((resolve) => setTimeout(resolve, LOGIN_WINDOW_MS - (now - recent[0]) + 250));
  }
}

// The way in lies over the page and is taken away once the program behind it can be used.
const DOOR = '#door';
const field = (page, kind) => page.locator(`${DOOR} input[autocomplete="${kind}"]`);
const passwordIsLent = (page) => field(page, 'new-password').first().waitFor({ timeout: 30000 }).then(() => true);

/// Fills in what the sign-in asks for on the page that is open. `rotateTo` is the password to set
/// when the one given is only lent; the answer says whether it was set.
async function signIn(page, { username = 'admin', password, rotateTo, fill = (input, value) => input.fill(value) }) {
  await field(page, 'username').waitFor({ timeout: 20000 });
  await field(page, 'username').fill(username);
  await fill(field(page, 'current-password'), password);
  await page.keyboard.press('Enter');
  const isIn = () => page.locator(DOOR).waitFor({ state: 'detached', timeout: 30000 }).then(() => false);
  let rotated;
  try {
    rotated = await Promise.any([isIn(), passwordIsLent(page)]);
  } catch (cause) {
    // Neither means it was refused, and the screen says why.
    const refusal = await page.locator(`${DOOR} [role="alert"]`).textContent({ timeout: 1000 }).catch(() => null);
    throw new Error(`${username} was not let in; the screen said: ${refusal?.trim() || '(nothing)'}`, { cause });
  }
  if (rotated) {
    await fill(field(page, 'current-password'), password);
    for (const nth of [0, 1]) await fill(field(page, 'new-password').nth(nth), rotateTo);
    await page.keyboard.press('Enter');
    await isIn();
  }
  await page.waitForSelector('aside', { timeout: 30000 });
  return rotated;
}

async function loginAsAdmin(page, { username = 'admin', password = 'admin', port, rotateTo } = {}) {
  const key = rotationKey(port, username);
  const current = rotatedPasswords.get(key) ?? password;
  await page.goto(port ? `https://127.0.0.1:${port}/` : `${baseUrl()}/`);
  await awaitLoginBudget(key);
  recordLoginAttempt(key);
  // The server refuses a new password equal to the current one (`auth_password_change`).
  const next = rotateTo ?? `${current}-rotated`;
  if (await signIn(page, { username, password: current, rotateTo: next })) {
    // It signs in once more with the new one.
    recordLoginAttempt(key);
    rotatedPasswords.set(key, next);
  }
}

module.exports = { loginAsAdmin, resetFreshNodeLogins, signIn };
