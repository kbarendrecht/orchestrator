// A project's badge and band: the colour it carries on the rail and the panes,
// drawn from its own image, its owner's avatar, or a gradient seeded by its path.

import { badgeHues, drawnHue, gradientBadge, identiconBadge } from './badge-art.js';
import { CHECKOUTS, el } from './core.js';

/** @typedef {import('./core.js').Target} Target */

/** What each band is called, in band order (`--co-1` is blue): the rail header's
 *  colour menu and the settings pane's Projects group both name them from here. */
export const BAND_NAMES = ['blue', 'green', 'purple', 'sand', 'rose', 'teal', 'olive', 'indigo'];

/* **Badges only with several projects, unless you ask for them always.** With one
 * project open a badge names the only choice there is, so the rail draws no project
 * header and the panes no badge; some people want the colour anyway. This browser's
 * preference, like the zoom. */
const BADGES_KEY = 'orch.alwaysBadges';
let alwaysBadges = (() => {
  try {
    return localStorage.getItem(BADGES_KEY) === '1';
  } catch (e) {
    return false;
  }
})();
/** @type {(() => void)[]} */
const badgeListeners = [];

/** Whether badges and the rail's project headers show: with several projects
 *  open, or always when you asked for it. */
export const badgesShown = () => alwaysBadges || CHECKOUTS.length > 1;
export const badgesAlways = () => alwaysBadges;
export function onBadgesChange(/** @type {() => void} */ fn) { badgeListeners.push(fn); }
export function setBadgesAlways(/** @type {boolean} */ on) {
  alwaysBadges = on;
  try {
    if (on) localStorage.setItem(BADGES_KEY, '1');
    else localStorage.removeItem(BADGES_KEY);
  } catch (e) { /* kept for this page only */ }
  for (const fn of badgeListeners) fn();
}

const bandColour = (/** @type {number} */ band) =>
  getComputedStyle(document.documentElement).getPropertyValue(`--co-${band}`).trim();

/** One checkout's badge hue; see [`badgeHues`]. */
function badgeHue(/** @type {Target} */ c) {
  return badgeHues(CHECKOUTS, bandColour).get(c.path) ?? drawnHue(c, bandColour);
}

/** Everything a checkout's badge draws from, for a pane's paint signature: the
 *  hue moves when another project opens, so the row alone does not say. */
export function badgeKey(/** @type {Target} */ c) {
  return [c.name, c.icon, c.image, c.repo, badgeHue(c)];
}

/** The GitHub owner's avatar for a checkout's repository, or `null` without one.
 *  GitHub has no icon per repository; the owner's avatar is what it shows.
 *
 *  **The profile route, not the avatar host by login.** `avatars.githubusercontent.com/<login>`
 *  answers an organisation with a placeholder octocat; `github.com/<login>.png`
 *  redirects to the real avatar for users and organisations alike. */
export function ownerAvatar(/** @type {Target} */ c) {
  const owner = c.repo?.split('/')[0] ?? '';
  return /^[A-Za-z0-9-]+$/.test(owner) ? `https://github.com/${owner}.png?size=64` : null;
}

/** A checkout's badge: an image of its own, or one drawn from its name.
 *
 *  **Auto is a chain**: the image the host found or was given, then the GitHub
 *  owner's avatar, then the gradient. Each image that fails to load, offline or
 *  gone, hands over to the next rather than leaving a hole. A style you picked
 *  wins over all of it, and the avatar style is that chain without the image. The colour you picked sets the hue; with none, the name
 *  does ([`badgeHues`]).
 *
 *  @param {Target} c
 */
export function checkoutBadge(c) {
  const node = el('span', 'co-badge');
  node.title = c.name;
  const chain = c.icon === 'avatar' ? [ownerAvatar(c)] : c.icon ? [] : [c.image, ownerAvatar(c)];
  const images = chain.filter((src) => src !== null);
  if (images.length) {
    const img = node.appendChild(el('img'));
    img.alt = '';
    img.src = /** @type {string} */ (images.shift());
    img.onerror = () => {
      const next = images.shift();
      if (next) img.src = next;
      else node.replaceChildren(gradientBadge(c.name, badgeHue(c)));
    };
    return node;
  }
  node.appendChild(c.icon === 'identicon' ? identiconBadge(c.name, badgeHue(c)) : gradientBadge(c.name, badgeHue(c)));
  return node;
}

