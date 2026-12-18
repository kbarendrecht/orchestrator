// The UI scale and the wheel speed: this browser's own two settings.

import { $, ctl } from './core.js';

/* The interface size. It scales the chrome's type only: the terminal and the
 * code each have their own px in the theme, and this leaves them alone.
 *
 * Kept in localStorage, like the column widths — it is this browser's opinion,
 * not something the daemon owns. */
/* What "100%" means: 1.155 of the stylesheet's own sizes, because the design was
 * drawn a little small for a full-screen window. Was 1.1, which read a step small
 * in practice: what used to be the 105% setting is now the default.
 *
 * Every text size in the sheet is
 * `calc(Npx * var(--fs))`, so this scales type and leaves layout alone — no
 * `zoom`, which is a legacy property that WebKitGTK mispaints at scale. */
/* Who wants to know the UI scale changed. A list rather than a direct call so
 * `setZoom` needs no opinion about what is scalable. */
/** @type {((scale: number) => void)[]} */
const scaleListeners = [];
export function onScaleChange(/** @type {(scale: number) => void} */ fn) { scaleListeners.push(fn); }

const FS_BASE = 1.155;
export const ZOOM = { key: 'orch.uiZoom', def: 1, min: 0.8, max: 1.5, step: 0.05 };

/** The body's own font size in px at a given scale, which is what the pane shows.
 *
 *  **Pixels rather than a percentage, so the three sizes are one question asked
 *  three times.** The stored value is still a scale — it has to be, because `--fs`
 *  multiplies every interface font size in the sheet —
 *  but "115%" answers a different question from "12px" and the pane was asking both
 *  under one heading. `BODY_PX` is the body's declared size before `--fs`, so the
 *  default reads as 13px, which is the size a ruler would give you.
 */
const BODY_PX = 11.25;   // `--t-body` in app.css, before `--fs`
const UI_PX_AT = (/** @type {number} */ z) => Math.round(BODY_PX * FS_BASE * z);
export const uiPx = () => UI_PX_AT(zoomScale);
export const UI_PX_MIN = UI_PX_AT(ZOOM.min);
export const UI_PX_MAX = UI_PX_AT(ZOOM.max);

/** Set the interface size by the px the pane shows. Rounds back to a scale. */
export const setUiPx = (/** @type {number} */ px) => setZoom(px / (BODY_PX * FS_BASE));

/** The user-facing scale, where 1 is the default. */
export let zoomScale = ZOOM.def;

export function setZoom(/** @type {number} */ z) {
  const next = Math.min(ZOOM.max, Math.max(ZOOM.min, Math.round(z * 100) / 100));
  zoomScale = next;
  document.documentElement.style.setProperty('--fs', String(next * FS_BASE * appZoom));
  // Written here as well as by the settings renderer, because the chords change the
  // scale with the pane open and a readout that only the buttons update is a readout
  // that disagrees with the board.
  $('fsval').textContent = `${UI_PX_AT(next)}px`;
  ctl('fsdown').disabled = next <= ZOOM.min;
  ctl('fsup').disabled = next >= ZOOM.max;
  // Announced rather than applied: the chrome around the terminals moves, and
  // refitting them is their own business.
  for (const fn of scaleListeners) fn(next);
  return next;
}

/* **App zoom is `MOD +` and `MOD -`: one factor over the interface, the terminal
 * and the diff together**, like a browser's. The three sizes in settings are what
 * 100% draws, so a chord never edits a setting and `MOD 0` takes back only what
 * the chords did. */
export const APP_ZOOM = { key: 'orch.appZoom', def: 1, min: 0.6, max: 2, step: 0.1 };

/** The app zoom, where 1 draws the settings' own sizes. */
export let appZoom = APP_ZOOM.def;

/** Who wants to know the app zoom changed: the terminals, whose font is not CSS. */
/** @type {((zoom: number) => void)[]} */
const appZoomListeners = [];
export function onAppZoom(/** @type {(zoom: number) => void} */ fn) { appZoomListeners.push(fn); }

export function setAppZoom(/** @type {number} */ z) {
  appZoom = Math.min(APP_ZOOM.max, Math.max(APP_ZOOM.min, Math.round(z * 100) / 100));
  document.documentElement.style.setProperty('--app-zoom', String(appZoom));
  setZoom(zoomScale);
  for (const fn of appZoomListeners) fn(appZoom);
  return appZoom;
}

export const loadAppZoom = () => Number(localStorage.getItem(APP_ZOOM.key)) || APP_ZOOM.def;

export function saveAppZoom(/** @type {number} */ z) {
  try {
    if (z === APP_ZOOM.def) localStorage.removeItem(APP_ZOOM.key);
    else localStorage.setItem(APP_ZOOM.key, String(z));
  } catch (e) { /* private mode: it still applies for this session */ }
}

/* **How far one wheel event travels in an agent pane.** A multiplier on the pixel
 * delta, shown as a speed where 100% is `WHEEL_BASE`, and applied to wheel-sized
 * events only (50px and up, see `term.js`). A trackpad is never scaled, which keeps
 * the fix that put this handler here in the first place: a slow drag needs every
 * pixel of its ~13px median delta.
 *
 * It exists because a *discrete* wheel is the opposite case: macOS accelerates a
 * notch and reports it as a ~180px delta with `deltaMode === 0`, so it never takes
 * the line-mode escape, and at a ~15px cell one notch travels about twelve lines.
 * That is far enough to lose your place in the transcript. Some people want that
 * speed, which is why this is a setting rather than a new fixed number.
 *
 * Applied to the *accumulated pixel delta*, never before a threshold — that is what
 * makes it work where xterm's own `scrollSensitivity` cannot: it multiplies before
 * a test that reads the raw delta, so a value that suits a mouse breaks a trackpad.
 *
 * localStorage, beside the zoom, for the reason stated there: it is this browser's
 * opinion — this machine and this mouse — not something the daemon owns. */
export const WHEEL = { key: 'orch.wheelSpeed', def: 1, min: 0.1, max: 7, step: 0.1 };

/** The multiplier 100% stands for. It was 1, which was too fast for a mouse
 *  wheel, and the old 30% is the new 100%. `max` is the old 200% on the new scale, so a speed somebody
 *  had picked still fits. */
const WHEEL_BASE = 0.3;

/** Where the setting lived when 100% was a multiplier of 1. */
const OLD_WHEEL_KEY = 'orch.wheelScale';

/** The multiplier `term.js` reads. A live binding, so lowering it takes effect on
 *  the next wheel event without the terminals re-importing anything. */
export let wheelScale = WHEEL.def * WHEEL_BASE;

/** The speed the pane shows, where 1 is 100%. */
export let wheelSpeed = WHEEL.def;

export function setWheel(/** @type {number} */ w) {
  // To the percent and no further: a speed carried over from the old scale is
  // rarely a whole step, and snapping it would change a speed somebody picked.
  const next = Math.min(WHEEL.max, Math.max(WHEEL.min, Math.round(w * 100) / 100));
  wheelSpeed = next;
  wheelScale = next * WHEEL_BASE;
  $('wsval').textContent = `${Math.round(next * 100)}%`;
  ctl('wsdown').disabled = next <= WHEEL.min;
  ctl('wsup').disabled = next >= WHEEL.max;
  return next;
}

/** The stored speed, moving one saved on the old scale across first.
 *
 *  **Converted, so a picked speed stays the speed it was.** Only a value somebody
 *  picked is stored at all (`saveWheel` removes the default), so the ones moved
 *  here are exactly the custom ones, and everyone else gets the new 100%. */
export function loadWheel() {
  try {
    const old = localStorage.getItem(OLD_WHEEL_KEY);
    if (old !== null) {
      localStorage.removeItem(OLD_WHEEL_KEY);
      const was = Number(old);
      if (was > 0) saveWheel(Math.round((was / WHEEL_BASE) * 100) / 100);
    }
    return Number(localStorage.getItem(WHEEL.key)) || WHEEL.def;
  } catch (e) { return WHEEL.def; }
}

export function saveWheel(/** @type {number} */ w) {
  try {
    if (w === WHEEL.def) localStorage.removeItem(WHEEL.key);
    else localStorage.setItem(WHEEL.key, String(w));
  } catch (e) { /* private mode: it still applies for this session */ }
}

export function saveZoom(/** @type {number} */ z) {
  try {
    if (z === ZOOM.def) localStorage.removeItem(ZOOM.key);
    else localStorage.setItem(ZOOM.key, String(z));
  } catch (e) { /* private mode: it still applies for this session */ }
}

