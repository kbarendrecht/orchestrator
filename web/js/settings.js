// The settings panel. The zoom control it offers lives in core, because the
// terminals read the scale too.

import { AGENT_LABEL, railCompact, setRailCompact, CHECKOUTS, activeCheckout, callOn, getOn, snapshotOf, ctl, $, borrowFocus, callHost, getHost, caret, closeLegend, el, MOD_LABEL, promptBox, onSelection, reason, returnFocus, snap } from './core.js';
import { badgesAlways, badgesShown, setBadgesAlways, BAND_NAMES, checkoutBadge, ownerAvatar } from './badges.js';
import { WHEEL, ZOOM, loadAppZoom, setAppZoom, setUiPx, uiPx, UI_PX_MAX, UI_PX_MIN, loadWheel, saveWheel, saveZoom, setWheel, setZoom, wheelSpeed } from './zoom.js';
import { currentPreset, detectedFonts, FONTS, fontStack, onThemeChange, PRESETS, resetTheme, SEE_THROUGH, setTheme, SIZE_MAX, SIZE_MIN, theme, validFontName } from './theme.js';
/* The arithmetic, for reading a typed hex back. A leaf with no imports of its own,
   so the module graph stays the DAG `dependency-cruiser` insists on — and the same
   parser `loadTheme` uses, so the pane and the store cannot disagree about what
   counts as a colour. */
import * as Palette from './palette.js';
import * as Voice from './voice.js';

const settingsOpen = () => !$('settings').hidden;

/** The project the project tabs read and write, by path. Set to the active one
 *  when the pane opens, and moved by a project heading. `null` before the first
 *  open. When it names a checkout that has since been closed, the active one
 *  stands in for reading, and Save refuses. */
let settingsAt = /** @type {string | null} */ (null);
/** @returns {import('./core.js').Target} */
const target = () => CHECKOUTS.find((c) => c.path === settingsAt) ?? activeCheckout();

/** The project tab buttons, as `index.html` wrote them, held so `renderProjects`
 *  can move them under whichever heading is unfolded. */
let projectTabs = /** @type {HTMLElement[]} */ ([]);

/** One heading per open project, the chosen one with its tabs under it.
 *
 *  **Option 3 of the settings groups review**: every project is a click away, and
 *  each wears the same badge as its rail header. The badge only shows with more
 *  than one project, as in the rail. */
function renderProjects() {
  const at = target();
  const several = badgesShown();
  /** @type {HTMLElement[]} */
  const nodes = [];
  for (const c of CHECKOUTS) {
    const open = c.path === at.path;
    /* Every heading is a button: it opens that project's own page, which holds its
       colour. The open one is picked like a tab while its page shows. */
    const head = el('button', 'settings-tgroup settings-co');
    head.setAttribute('type', 'button');
    if (open) {
      head.dataset.open = '';
      head.setAttribute('aria-selected', String(currentTab() === 'project'));
    }
    if (several) {
      const badge = checkoutBadge(c);
      badge.setAttribute('aria-hidden', 'true');
      head.appendChild(badge);
    }
    head.append(c.name);
    head.title = `${c.name}: its colour, and its settings under it`;
    head.onclick = () => openProject(c.path);
    nodes.push(head);
    if (open) nodes.push(...projectTabs);
  }
  $('setprojects').replaceChildren(...nodes);
}

/** The project page: a preview of the badge, what it shows, and its colour.
 *
 *  **What it shows comes first**, because whether the colour does anything
 *  depends on it: a badge showing an image has no hue. On the project's own page
 *  because it is that project's setting, and the rail's "colour and icon…" lands
 *  here. Written to the host at once; the host sends the new list back, and
 *  `refreshProjects` draws it. */
function renderProjectColours() {
  const c = CHECKOUTS.find((x) => x.path === target().path);
  if (!c) {
    for (const id of ['setbadge', 'seticon', 'setcolour']) $(id).replaceChildren();
    return;
  }
  const label = (/** @type {{ band?: number, colour?: string, icon?: string, icon_file?: string }} */ change) => {
    void callHost('/api/host/checkout/label', { path: c.path, ...change }).catch((e) => {
      $('setnote').textContent = reason(e);
    });
  };
  const shown = badgeSource(c);
  renderBadgePreview(c, shown.says);
  renderProjectIcon(c, label);

  const row = el('div', `settings-row${shown.image ? ' settings-off' : ''}`);
  const k = row.appendChild(el('span', 'settings-k', 'Hue of the gradient or pattern'));
  if (shown.image) k.appendChild(el('span', 'settings-sub', 'not used while the badge shows an image'));
  const swatches = row.appendChild(el('span', 'settings-step cosw'));
  const pick = (/** @type {number} */ band) => label({ band });
  BAND_NAMES.forEach((name, i) => {
    const b = swatches.appendChild(el('button', 'cosw-b'));
    b.type = 'button';
    b.style.setProperty('--sw', `var(--co-${i + 1})`);
    b.title = `${name} for ${c.name}`;
    b.setAttribute('aria-label', `${name} for ${c.name}`);
    b.setAttribute('aria-pressed', String(!c.colour && c.band === i + 1));
    b.onclick = () => pick(i + 1);
  });
  const own = swatches.appendChild(el('input', 'cosw-b cosw-own'));
  own.type = 'color';
  own.value = c.colour ?? '#7E9CC4';
  own.classList.toggle('on', !!c.colour);
  own.title = `a colour of your own for ${c.name}`;
  own.setAttribute('aria-label', own.title);
  own.onchange = () => {
    label({ colour: own.value });
    $('setnote').textContent = nearState(own.value);
  };
  const auto = swatches.appendChild(el('button', 'cosw-auto', 'from name'));
  auto.type = 'button';
  auto.title = `${c.name} takes a hue drawn from its name, kept clear of the other projects`;
  auto.setAttribute('aria-pressed', String(!c.band && !c.colour));
  auto.onclick = () => pick(0);
  $('setcolour').replaceChildren(row);
}

/** What a checkout's badge is showing and why, in the order `checkoutBadge`
 *  tries: a picked style, a picked file, an image in the project, the GitHub
 *  owner's avatar, the gradient. An image that fails to load is not knowable here,
 *  so a broken one still reads as the image it was meant to be.
 *
 *  @param {import('./core.js').Target} c
 *  @returns {{ says: string, image: boolean }}
 */
function badgeSource(c) {
  if (c.icon === 'identicon') return { says: 'a pattern drawn from its name', image: false };
  if (c.icon === 'gradient') return { says: 'a gradient drawn from its name', image: false };
  if (c.icon === 'avatar' && ownerAvatar(c)) return { says: `its GitHub owner's avatar, ${c.repo?.split('/')[0]}`, image: true };
  if (c.icon_file) return { says: `${c.icon_file.split('/').pop()}, the file you picked`, image: true };
  if (c.image) return { says: `${c.image_file}, found in the project`, image: true };
  if (ownerAvatar(c)) return { says: `its GitHub owner's avatar, ${c.repo?.split('/')[0]}`, image: true };
  return { says: 'a gradient drawn from its name: it has no image of its own', image: false };
}

/** The badge as it looks, large, with the name and the one line that says why
 *  it looks that way. */
function renderBadgePreview(/** @type {import('./core.js').Target} */ c, /** @type {string} */ says) {
  const head = el('div', 'settings-badge');
  const badge = checkoutBadge(c);
  badge.setAttribute('aria-hidden', 'true');
  const words = el('div');
  words.append(el('b', '', c.name), el('span', '', says));
  head.append(badge, words);
  $('setbadge').replaceChildren(head);
}

/** What the badge shows: auto, a gradient, a pattern, or an image file.
 *
 *  The file comes from the native dialog, starting in the project. A browser tab
 *  has no dialog, so there it is a path typed into the app's own prompt.
 *
 *  @param {import('./core.js').Target} c
 *  @param {(change: { icon?: string, icon_file?: string }) => void} label
 */
function renderProjectIcon(c, label) {
  const row = el('div', 'settings-row');
  row.appendChild(el('span', 'settings-k', 'Shows'));
  const step = row.appendChild(el('span', 'settings-step'));
  const seg = step.appendChild(el('span', 'opseg'));
  const fileShown = !c.icon && !!c.icon_file;
  /** @type {[string, string, boolean, () => void][]} */
  const choices = [
    ['Auto', `${c.name}'s own image, else its GitHub owner's avatar, else a gradient`, !c.icon && !c.icon_file, () => label({ icon: 'auto', icon_file: '' })],
    ['Gradient', 'two hues and the initial', c.icon === 'gradient', () => label({ icon: 'gradient' })],
    ['Pattern', 'a pattern drawn from the name, no letters', c.icon === 'identicon', () => label({ icon: 'identicon' })],
    ...(ownerAvatar(c) ? [/** @type {[string, string, boolean, () => void]} */ (['GitHub', `${c.repo?.split('/')[0]}'s avatar, even when the project has an image`, c.icon === 'avatar', () => label({ icon: 'avatar' })])] : []),
    [fileShown ? (c.icon_file?.split('/').pop() ?? 'Image file…') : 'Image file…', c.icon_file ?? 'an image of your own: svg, png, ico, webp or jpg', fileShown, () => void pickFile()],
  ];
  for (const [text, title, on, act] of choices) {
    const b = seg.appendChild(el('button', `opsegb${on ? ' sel' : ''}`, text));
    b.type = 'button';
    b.title = title;
    b.setAttribute('aria-pressed', String(on));
    b.onclick = act;
  }
  const pickFile = async () => {
    const picked = await callHost('/api/host/checkout/pick-icon', { path: c.path })
      .then((/** @type {{ path: string | null }} */ r) => r.path)
      .catch((/** @type {unknown} */ e) => {
        if (reason(e).includes('no native window')) {
          return promptBox(`The path of an image for ${c.name}`, { value: c.icon_file ?? '', placeholder: '/path/to/logo.svg' });
        }
        $('setnote').textContent = reason(e);
        return null;
      });
    if (picked) label({ icon_file: picked, icon: 'auto' });
  };
  if (c.icon_file) {
    const clear = step.appendChild(el('button', 'cosw-auto', 'clear file'));
    clear.type = 'button';
    clear.title = `stop using ${c.icon_file}`;
    clear.onclick = () => label({ icon_file: '' });
  }
  const help = el('p', 'settings-help', 'Auto shows the project\'s own image, then its GitHub owner\'s avatar, then a gradient.');
  $('seticon').replaceChildren(row, help);
}

/** A warning when a picked colour is close to amber or red, which the rail uses to
 *  say a session needs you or failed; empty otherwise. A warning and not a refusal:
 *  the badge carries letters, so the colour is never the only thing it says. */
function nearState(/** @type {string} */ hex) {
  const near = (/** @type {string} */ state) => {
    const [a, b] = [Palette.parseHex(hex), Palette.parseHex(state)];
    return !!a && !!b && Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]) < 60;
  };
  const token = (/** @type {string} */ name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  if (near(token('--attn'))) return 'that colour is close to the amber that means a session needs you';
  if (near(token('--bad'))) return 'that colour is close to the red that means a session failed';
  return '';
}

/** Redraw what the pane shows about the open projects, after the host sent a new
 *  list: a colour picked here, a project opened or closed elsewhere. */
export function refreshProjects() {
  if (!settingsOpen()) return;
  renderProjects();
  renderProjectColours();
}

/** Point the project tabs at another open project.
 *
 *  **Refused while a draft is unsaved**, rather than asking or throwing it away:
 *  the pane keeps a draft across a close on purpose, and a switch that dropped it
 *  would be the silent loss that rule is there to stop. The foot says which.
 *
 *  @returns {boolean} whether the pane now shows `path` */
function pickProject(/** @type {string} */ path) {
  if (path === target().path) return true;
  if (dirty) {
    $('setnote').textContent = `save or discard the changes to ${target().name} first`;
    return false;
  }
  settingsAt = path;
  renderProjects();
  renderProjectColours();
  void loadConfigInto(true);
  return true;
}

/** Open the pane on a project's own page: its heading here, and "colour and icon…" in the
 *  rail header's menu. */
function openProject(/** @type {string} */ path) {
  if (!settingsOpen()) openSettings();
  if (pickProject(path)) showTab('project');
}

/** The text boxes that stand for an argv, and the config key each carries. */
const ARGV_FIELDS = /** @type {const} */ ([
  ['setreviews', 'reviews_command'],
]);

/** What each of those was when the pane last read the config, before joining.
 *
 *  `"a b".split(/\s+/)` cannot recover `["a b"]`, so a field the user never touched
 *  has to go back exactly as it came. See `loadConfigInto`. */
/** @type {Map<string, string[]>} */
const loadedArgv = new Map();

/** Whether the config half holds edits that have not been saved.
 *
 *  **Because closing this pane used to throw them away in silence.** Typing an
 *  upstream ref and a worktree-setup command and then pressing Esc — the documented
 *  way out — left no trace of either, and reopening showed the old values as though
 *  nothing had been typed. The comment by the close handler argued only about clicks
 *  landing outside the pane; Esc and the gear were never in its scope.
 *
 *  So the draft outlives the pane instead: `loadConfigInto` refuses to overwrite it,
 *  the foot says it is there, and Discard is the way to let it go. Nothing asks a
 *  question on the way out, because a dialog on close is a toll paid by everyone who
 *  only came to read a setting.
 */
let dirty = false;

/** The draft as `saveSettings` would send it, at the last read. `null` before the
 *  first read answers, so an edit typed while it is in the air still counts. */
let loadedBody = /** @type {string | null} */ (null);

/** Whether the draft differs from what was read, worked out again on every edit.
 *
 *  **Compared, not latched.** It was a flag that any edit set and only Save or
 *  Discard cleared, so typing a value and then putting it back left the pane
 *  saying "unsaved changes" about a draft identical to the config. The body is
 *  what Save would write, so "unsaved" means exactly "Save would change
 *  something". */
function markDirty() {
  if (promoted && sameRules()) {
    // The edit that promoted the source has been undone, so the promotion goes too:
    // it was implied by that edit, and left behind it is a change nobody made.
    ctl('setrvsource').value = 'default';
    promoted = false;
    showReviewSource();
  }
  dirty = loadedBody === null || JSON.stringify(draftBody()) !== loadedBody;
  showDirty();
}

function showDirty() {
  $('setdiscard').hidden = !dirty;
  /* **Red, and with a dot.** The foot note is `--faint-solid`, which is right for
     "saved, restarting…" and wrong for the one line in this pane that is asking you
     to do something: it sat at the bottom of a 1850px card in the dimmest colour the
     palette has, next to a Save button that looked exactly as it always does. */
  $('setnote').classList.toggle('dirty', dirty);
  if (dirty) $('setnote').textContent = 'unsaved changes';
  else if ($('setnote').textContent === 'unsaved changes') $('setnote').textContent = '';
}

function closeSettings() {
  $('settings').hidden = true;
  returnFocus('settings', $('settings'));
  $('gearbtn').setAttribute('aria-expanded', 'false');
}

// A working copy of `main_processes` while the panel is open. Each field is kept
// as the string the input shows (command joined by spaces, patterns by commas);
// `saveSettings` parses them back to arrays. Mutated in place by the row inputs.
/** One row of the processes editor: the strings the fields are bound to.
 *  Every field is the string the input holds, not the shape the daemon takes —
 *  `save` splits them back. `open` is the row's fold state and never travels.
 *  `was` is the spec as read, `null` for a row added here.
 *  @type {{ name: string, command: string, ok_patterns: string,
 *           failure_patterns: string, restart: string, autostart: boolean,
 *           stop_command: string, open?: boolean,
 *           was: { name?: string, command?: string[], ok_patterns?: string[],
 *                  failure_patterns?: string[], stop_command?: string[] } | null }[]} */
let procDraft = [];

function openSettings() {
  // Two panes over the same pane is one too many, and the legend is the one you
  // were done with the moment you reached for this.
  borrowFocus('settings');
  closeLegend();
  $('settingsver').textContent = snap.version ? `orchd ${snap.version}` : '';
  if (!dirty) $('setnote').textContent = '';
  // The active project, unless a draft is open for another: the draft is the one
  // you came back for.
  if (!dirty || !settingsAt) settingsAt = activeCheckout().path;
  renderProjects();
  renderProjectColours();
  $('settings').hidden = false;
  showTab(currentTab());
  $('gearbtn').setAttribute('aria-expanded', 'true');
  showDirty();
  // The panel edits the daemon's config, not the snapshot, so read it fresh.
  void loadConfigInto();
  void loadUsagePing();
  void loadFeatures();
  void loadVoice();
}

/** The usage ping's last write, so a read waits for it rather than racing it. */
let pingSaving = Promise.resolve();
/** Whether a read is in flight, so a write finishing under it leaves the box
 *  disabled — the read is what enables it. */
let pingLoading = false;

/** Read the usage ping's setting into its checkbox.
 *
 *  Disabled until the host answers, so a click cannot land on a box showing a
 *  guess. One that never answers stays disabled, which is the honest state.
 *  **After any write in flight**: reopening the pane while a toggle is still
 *  saving used to read the old value, or let the write's `finally` enable the box
 *  before this read had answered. */
async function loadUsagePing() {
  const box = ctl('setping');
  box.disabled = true;
  pingLoading = true;
  try {
    await pingSaving;
    box.checked = !!(await getHost('/api/host/usage-ping')).on;
    box.disabled = false;
  } catch (e) {
    $('setnote').textContent = `could not read the usage ping setting: ${reason(e)}`;
  } finally {
    pingLoading = false;
  }
}

/** Write the checkbox to `host.json`, at once: it is the install's, not part of
 *  the checkout's draft that Save sends. A write that fails puts the box back, so
 *  it never shows the opposite of what the file holds. */
function saveUsagePing() {
  const box = ctl('setping');
  const on = !!box.checked;
  box.disabled = true;
  pingSaving = (async () => {
    try {
      await callHost('/api/host/usage-ping', { on });
    } catch (e) {
      box.checked = !on;
      $('setnote').textContent = `could not save the usage ping setting: ${reason(e)}`;
    } finally {
      if (!pingLoading) box.disabled = false;
    }
  })();
  return pingSaving;
}

/** The features' last write and whether a read is in flight: the usage ping's
 *  two guards, for the same two races. */
let featuresSaving = Promise.resolve();
let featuresLoading = false;

/** Read the app's features into their checkboxes, disabled until the host
 *  answers, as the usage ping's box is. */
async function loadFeatures() {
  const box = ctl('setrefine');
  box.disabled = true;
  featuresLoading = true;
  try {
    await featuresSaving;
    box.checked = !!(await getHost('/api/host/features')).refine_preview;
    box.disabled = false;
  } catch (e) {
    $('setnote').textContent = `could not read the features: ${reason(e)}`;
  } finally {
    featuresLoading = false;
  }
}

/** Write the features to `host.json` and restart the app: each daemon reads
 *  them only as its `--feature` at start, so a save alone changes nothing. */
function saveFeatures() {
  const box = ctl('setrefine');
  const on = !!box.checked;
  box.disabled = true;
  featuresSaving = (async () => {
    try {
      await callHost('/api/host/features', { refine_preview: on });
    } catch (e) {
      box.checked = !on;
      $('setnote').textContent = `could not save the features: ${reason(e)}`;
      return;
    } finally {
      if (!featuresLoading) box.disabled = false;
    }
    // The same restart the config save does, and the same answer in a browser
    // tab, which has no window to restart.
    $('setnote').textContent = 'saved, restarting\u2026';
    try {
      await callHost('/api/window/restart');
    } catch (e) {
      $('setnote').textContent = `saved, restart orchd to apply (${reason(e)})`;
    }
  })();
  return featuresSaving;
}

/** The voice switch's last write, the usage ping's guard for the same race. */
let voiceSaving = Promise.resolve();
/** The poll that follows a model download while the pane is open. */
let voicePoll = 0;

/** What the model row says, from `GET /api/host/voice`'s `model`. */
function voiceModelText(/** @type {{state: string, done: number, total: number, error: string | null}} */ model) {
  switch (model.state) {
    case 'ready': return 'ready';
    case 'downloading': return `downloading ${Math.floor((100 * model.done) / Math.max(model.total, 1))}%`;
    case 'failed': return `failed: ${model.error || 'unknown'}`;
    default: return model.done ? 'paused' : 'not downloaded';
  }
}

/** Read the voice setting and the model's state into the Voice tab.
 *
 *  The tab itself is only shown where the host says voice can run, so an Intel
 *  Mac or a Linux box never sees a switch for a button it will not get. While the
 *  model downloads, this reads again every second for as long as the pane is open. */
async function loadVoice() {
  clearTimeout(voicePoll);
  const box = ctl('setvoice');
  box.disabled = true;
  try {
    await voiceSaving;
    const v = await getHost('/api/host/voice');
    $('settabvoice').hidden = !v.supported;
    if (!v.supported && $('settings').dataset.tab === 'voice') showTab('theme');
    box.checked = !!v.on;
    box.disabled = false;
    const model = $('setvoicemodel');
    model.textContent = voiceModelText(v.model);
    model.className = `voice-model ${v.model.state}`;
    $('setvoiceremove').hidden = !v.model.done || v.model.state === 'downloading';
    $('setvoicedir').textContent = v.recordings || '';
    if (v.model.state === 'downloading' && settingsOpen()) {
      voicePoll = window.setTimeout(() => void loadVoice(), 1000);
    } else {
      // The switch or the model changed what the top bar may show.
      void Voice.refresh();
    }
  } catch (e) {
    $('setnote').textContent = `could not read the voice setting: ${reason(e)}`;
  }
}

/** Write the switch to `host.json` at once. On starts the download, which the
 *  next read shows; a write that fails puts the box back. */
function saveVoice() {
  const box = ctl('setvoice');
  const on = !!box.checked;
  box.disabled = true;
  voiceSaving = (async () => {
    try {
      await callHost('/api/host/voice', { on });
    } catch (e) {
      box.checked = !on;
      $('setnote').textContent = `could not save the voice setting: ${reason(e)}`;
    }
  })();
  return voiceSaving.then(loadVoice);
}

async function removeVoiceModel() {
  try {
    await callHost('/api/host/voice/remove');
  } catch (e) {
    $('setnote').textContent = `could not remove the voice model: ${reason(e)}`;
  }
  await loadVoice();
}

async function loadConfigInto(force = false) {
  // A draft is worth more than a fresh read: the values on disk have not changed
  // since the read that produced the draft, and overwriting it here is exactly the
  // silent loss `dirty` exists to stop.
  if (dirty && !force) return;
  const at = target().path;
  let cfg;
  try {
    cfg = await getOn(target(), '/api/config');
  } catch (e) {
    if (target().path === at) $('setnote').textContent = reason(e);
    return;
  }
  // Another project was picked while this was in the air, and its own read is
  // the one the fields are for: this answer landing last would put one project's
  // config under another's heading, and Save would write it there.
  if (target().path !== at) return;
  /* **And again after the read**, because the pane is open and typeable while it
     is in the air: somebody who typed straight after opening lost the text to the
     answer, which then wrote `dirty = false` under it. It was page-check's
     "a config field marks the pane unsaved" failing one run in three. */
  if (dirty && !force) return;
  ctl('setlang').value = cfg.default_language || '';
  ctl('setstoryref').value = cfg.story_link?.prefix || '';
  ctl('setstoryurl').value = cfg.story_link?.url || '';
  /* Read-only, and the pane says so. A tracker is three fields, one of them a
     per-site host, so the old dropdown of two names cannot spell one — and a
     control that writes part of it is how a hand-edited tracker would get
     replaced by whatever the control happened to show. `/api/config` no longer
     carries it either, so this reads the snapshot's own answer. */
  const tracker = snapshotOf(target().path)?.tracker_server;
  $('settracker').textContent = tracker ? `${tracker} (config.json)` : 'none';
  ctl('setupref').value = cfg.upstream_ref || '';
  ctl('setupremote').value = cfg.upstream_remote || '';
  /* **Remembered as they were read, because joining an argv is lossy.** A config
     holding `["sh", "-c", "git fetch && git rebase upstream/develop"]` shows here
     as one line, and `argv()` below would split it back into nine words — so
     opening the pane to change the retention days and pressing Save silently
     rewrote a working command into `sh -c git` with the rest as positional
     arguments, and nothing said so. `argvOf` sends the original back whenever the
     text has not been touched. */
  for (const [id, key] of ARGV_FIELDS) {
    const was = cfg[key] || [];
    loadedArgv.set(id, was);
    ctl(id).value = was.join(' ');
  }
  /* **The queue's three sources, and the fields of the one that has any.** The
     rules are read whichever source is selected, so switching to `command` and
     back does not lose what was typed into them — the daemon stores them the same
     way, for the same reason. */
  const rules = cfg.reviews_rules || {};
  const filter = rules.filter || {};
  ctl('setrvsource').value = cfg.reviews_source || 'default';
  ctl('setrvprompt').value = cfg.review_prompt || '';
  ctl('sethrprompt').value = cfg.handle_review_prompt || '';
  ctl('setrvplaceme').value = rules.asked_of_me || 'above';
  ctl('setrvplaceteam').value = rules.asked_of_team || 'above';
  ctl('setrvany').value = (filter.labels_any || []).join(', ');
  ctl('setrvhigh').value = (rules.high_labels || []).join(', ');
  ctl('setrvlow').value = (rules.low_labels || []).join(', ');
  ctl('setrvskip').value = (rules.skip_labels || []).join(', ');
  ctl('setrvasked').checked = !!filter.requested_only;
  ctl('setrvnodraft').checked = !!filter.hide_drafts;
  ctl('setrvnoblocked').checked = !!filter.hide_blocked;
  showReviewSource();

  // Numbers go in as numbers: `value = 0` on a number input renders "0", which is
  // the setting being off said out loud, where '' would read as unset.
  ctl('setretain').value = String(cfg.worktree_retention_days ?? 0);
  ctl('setidle').value = String(cfg.sleep_idle_after_minutes ?? 60);
  ctl('setseveral').checked = !!cfg.allow_several_in_main;
  ctl('setprotect').checked = cfg.protect_base !== false;
  ctl('setagent').value = cfg.default_agent || '';
  dirty = false;
  showDirty();
  procDraft = (cfg.main_processes || []).map((/** @type {any} */ p) => ({
    name: p.name || '',
    command: (p.command || []).join(' '),
    ok_patterns: (p.ok_patterns || []).join(', '),
    failure_patterns: (p.failure_patterns || []).join(', '),
    restart: p.restart || 'never',
    autostart: !!p.autostart,
    stop_command: (p.stop_command || []).join(' '),
    // The spec as read, for the reason `loadedArgv` keeps the argv fields: see
    // `saveSettings`.
    was: p,
  }));
  renderProcs();
  promoted = false;
  loadedBody = JSON.stringify(draftBody());
}

// A labelled text input bound to one string field of a process draft.
function procField(/** @type {string} */ label, /** @type {{ name: string, command: string, ok_patterns: string, failure_patterns: string, restart: string, autostart: boolean, stop_command: string, open?: boolean }} */ p, /** @type {'name' | 'command' | 'ok_patterns' | 'failure_patterns' | 'stop_command'} */ key) {
  const row = el('label', 'settings-field');
  row.appendChild(el('span', 'settings-k', label));
  const inp = el('input', 'settings-in');
  inp.type = 'text';
  inp.spellcheck = false;
  inp.value = p[key];
  inp.oninput = () => { p[key] = inp.value; };
  row.appendChild(inp);
  return row;
}

function renderProcs() {
  const host = $('setprocs');
  host.replaceChildren();
  $('setproccount').textContent = procDraft.length ? String(procDraft.length) : 'none';

  procDraft.forEach((p, i) => {
    const box = el('div', 'settings-proc');

    const top = el('div', 'settings-proc-top');
    const fold = el('button', 'settings-fold');
    fold.type = 'button';
    fold.setAttribute('aria-expanded', String(!!p.open));
    fold.appendChild(caret());
    fold.onclick = () => { p.open = !p.open; renderProcs(); };
    top.appendChild(fold);
    const name = el('input', 'settings-in');
    name.type = 'text';
    name.spellcheck = false;
    name.value = p.name;
    name.placeholder = 'name';
    name.oninput = () => { p.name = name.value; };
    top.appendChild(name);
    const auto = el('label', 'settings-proc-auto');
    const cb = el('input');
    cb.type = 'checkbox';
    cb.checked = p.autostart;
    cb.onchange = () => { p.autostart = cb.checked; };
    auto.appendChild(cb);
    auto.appendChild(el('span', null, 'autostart'));
    top.appendChild(auto);
    const del = el('button', 'settings-proc-del', 'remove');
    del.type = 'button';
    del.onclick = () => { procDraft.splice(i, 1); markDirty(); renderProcs(); };
    top.appendChild(del);
    box.appendChild(top);

    // Collapsed shows what it is and whether it starts itself; the four fields
    // underneath are the ones you set once and then scroll past forever.
    if (!p.open) {
      const gist = el('div', 'settings-proc-gist');
      gist.textContent = p.command || 'no command';
      gist.title = p.command || '';
      box.appendChild(gist);
      host.appendChild(box);
      return;
    }

    box.appendChild(procField('command', p, 'command'));
    box.appendChild(procField('ok when', p, 'ok_patterns'));
    box.appendChild(procField('fails when', p, 'failure_patterns'));
    /* Empty for anything ordinary. It is here rather than config-file-only for a
       blunt reason: this panel posts the whole process list, so a field it did not
       carry would be erased by the next save. */
    box.appendChild(procField('stop with', p, 'stop_command'));

    const rrow = el('label', 'settings-field');
    rrow.appendChild(el('span', 'settings-k', 'restart'));
    const sel = el('select', 'settings-in');
    for (const v of ['never', 'on_failure']) {
      const o = el('option', null, v);
      o.value = v;
      sel.appendChild(o);
    }
    sel.value = p.restart;
    sel.onchange = () => { p.restart = sel.value; };
    rrow.appendChild(sel);
    box.appendChild(rrow);

    host.appendChild(box);
  });
}

/** Show the fields the selected source actually uses, and no others.
 *
 *  **Hidden rather than removed**, which is what lets a draft survive a look at
 *  another source: the inputs keep their values and `saveSettings` reads them all
 *  whatever is selected. */
function showReviewSource() {
  const source = ctl('setrvsource').value;
  // `default` is `custom` with nothing set, so both show the same fields: the
  // difference is whether they are applied, not whether they exist.
  $('setrvcustom').hidden = source === 'command';
  $('setrvcmdrow').hidden = source !== 'command';
}

/** The ids the rules are typed into, so an edit can say which mode it implies. */
const RULE_FIELDS = [
  'setrvany', 'setrvhigh', 'setrvlow', 'setrvskip',
  'setrvasked', 'setrvnodraft', 'setrvnoblocked',
  'setrvplaceme', 'setrvplaceteam',
];

/** Typing a rule while the source is `default` means you want it applied.
 *
 *  **Because the alternative is a field that does nothing and says nothing.** The
 *  fields are shown under `default` so you can see what there is to change; left
 *  at that, filling one in and pressing Save would write a rule the daemon then
 *  ignores, with the pane looking exactly as it did. Promoting on the first edit
 *  is the only reading of that edit that is not a trap. Nothing promotes away from
 *  `command`: its fields are hidden, so no edit can reach here. */
function promoteOnEdit() {
  const sel = ctl('setrvsource');
  if (sel.value !== 'default') return;
  sel.value = 'custom';
  promoted = true;
  showReviewSource();
}

/** Whether the source is `custom` only because `promoteOnEdit` made it so. A pick
 *  from the select clears it: that one is a choice, and is never taken back. */
let promoted = false;

/** Whether the rules are back to what was read. */
function sameRules() {
  if (loadedBody === null) return false;
  return JSON.stringify(draftBody().reviews_rules)
    === JSON.stringify(JSON.parse(loadedBody).reviews_rules);
}

/** The config the form holds, in the shape `/api/config` takes. */
function draftBody() {
  const argv = (/** @type {string} */ s) => (s.trim() ? s.trim().split(/\s+/) : []);
  /* The value to send for an argv field: what was read, unless you edited the box.
     See `loadConfigInto` for the quoting this protects. */
  const argvOf = (/** @type {string} */ id) => {
    const was = loadedArgv.get(id);
    const now = ctl(id).value;
    return was && was.join(' ') === now ? was : argv(now);
  };
  const list = (/** @type {string} */ s) => s.split(',').map((/** @type {string} */ x) => x.trim()).filter(Boolean);
  return {
    default_language: ctl('setlang').value.trim(),
    /* Both or neither: half a story link is no link, and the daemon would read
       it as unset anyway (`StoryLink::usable`). */
    story_link: ctl('setstoryref').value.trim() && ctl('setstoryurl').value.trim()
      ? { prefix: ctl('setstoryref').value.trim(), url: ctl('setstoryurl').value.trim() }
      : null,
    upstream_ref: ctl('setupref').value.trim(),
    upstream_remote: ctl('setupremote').value.trim(),
    reviews_command: argvOf('setreviews'),
    reviews_source: ctl('setrvsource').value,
    // Blank is unset, and the daemon types its own skills.
    review_prompt: ctl('setrvprompt').value.trim() || null,
    handle_review_prompt: ctl('sethrprompt').value.trim() || null,
    /* **Sent whichever source is selected.** The daemon ignores them unless the
       source is `custom`, and keeping them means picking `command` for an
       afternoon does not cost you the labels you had worked out. */
    reviews_rules: {
      filter: {
        labels_any: list(ctl('setrvany').value),
        hide_drafts: !!ctl('setrvnodraft').checked,
        hide_blocked: !!ctl('setrvnoblocked').checked,
        requested_only: !!ctl('setrvasked').checked,
      },
      high_labels: list(ctl('setrvhigh').value),
      low_labels: list(ctl('setrvlow').value),
      skip_labels: list(ctl('setrvskip').value),
      asked_of_me: ctl('setrvplaceme').value,
      asked_of_team: ctl('setrvplaceteam').value,
    },
    // A blank box means "keep forever" rather than NaN, and a negative number is
    // not a shorter retention.
    worktree_retention_days: Math.max(0, Math.trunc(Number(ctl('setretain').value) || 0)),
    sleep_idle_after_minutes: Math.max(0, Math.trunc(Number(ctl('setidle').value) || 0)),
    allow_several_in_main: !!ctl('setseveral').checked,
    protect_base: !!ctl('setprotect').checked,
    default_agent: ctl('setagent').value || null,
    /* **A field nobody edited goes back as it was read**, the rule `argvOf` keeps
       for the other argv fields. Joining is lossy here too, since `sh -c "a && b"`
       splits into words and a pattern holding a comma splits in two, and it
       costs more now: the daemon restarts when `main_processes` differs from
       what it runs, so a save that only changed the retention days restarted the
       daemon, every time, and rewrote the command on the way. */
    main_processes: procDraft.map((p) => {
      const was = p.was;
      const kept = (/** @type {string} */ text, /** @type {string[] | undefined} */ from, /** @type {string} */ sep) =>
        (from && text === from.join(sep) ? from : null);
      return {
        name: was && p.name === was.name ? was.name : p.name.trim(),
        command: kept(p.command, was?.command, ' ') ?? argv(p.command),
        failure_patterns: kept(p.failure_patterns, was?.failure_patterns, ', ') ?? list(p.failure_patterns),
        ok_patterns: kept(p.ok_patterns, was?.ok_patterns, ', ') ?? list(p.ok_patterns),
        restart: p.restart,
        autostart: p.autostart,
        stop_command: kept(p.stop_command, was?.stop_command, ' ') ?? argv(p.stop_command),
      };
    }),
  };
}

async function saveSettings() {
  /* The project the draft was read from, never the stand-in: closed with a draft
     open, `target()` falls back to the active one, and saving there would write
     one project's config into another. */
  const at = CHECKOUTS.find((c) => c.path === settingsAt);
  if (!at) {
    $('setnote').textContent = 'that project was closed, discard the changes';
    return;
  }
  let answer;
  try {
    answer = await callOn(at, '/api/config', draftBody());
  } catch (e) {
    $('setnote').textContent = reason(e);
    return;
  }
  /* **Most of it is already applied.** The daemon reads every setting when it
     uses it, except the three it builds on at start — the upstream ref and remote,
     and the main processes — and `restart_required` says whether one of those
     moved. Restarting for the rest used to make trying a review command a restart
     each time you changed your mind. */
  if (!answer?.restart_required) {
    // Read back, not just marked clean: `loadedArgv` has to hold what was saved,
    // or the next save re-splits a quoted argument it no longer recognises.
    await loadConfigInto(true);
    $('setnote').textContent = 'saved and applied';
    return;
  }
  /* The restart is the same one the agent-upgrade bar offers: the window goes
     down, the daemon takes its sessions with it, and `auto_resume` brings the
     live ones back with `--resume`. */
  $('setnote').textContent = 'saved, restarting\u2026';
  try {
    await callHost('/api/window/restart');
  } catch (e) {
    // A browser tab has no window to restart, and the daemon says so. Then the
    // old sentence is the right one: it is saved, and it applies when you restart
    // it yourself.
    $('setnote').textContent = `saved, restart orchd to apply (${reason(e)})`;
  }
}

/** The bundled face each role falls back to when a custom name is cleared. */
const THEME_DEF_KEY = { ui: 'geist', mono: 'jetbrains', code: 'jetbrains' };

/** What each font role is called in the pane, and which size rides with it. */
/** @type {{ role: import('./theme.js').Role, size: 'termSize' | 'diffSize' | null, step?: string }[]} */
const ROLES = [
  { role: 'ui', size: null },        // the interface size is the board zoom
  { role: 'mono', size: 'termSize', step: 'ts' },
  { role: 'code', size: 'diffSize', step: 'ds' },
];

/** Say why something was refused, under the rows it is about — and out loud.
 *
 *  **Two places, because a sentence nobody hears is not a refusal.** The pane already
 *  had the note; what it never had was `#live`, the polite region the rail
 *  announces through, so a screen reader was told nothing when a font name was
 *  declined. Passing `''` clears both.
 */
function noteFor(/** @type {import('./theme.js').Role} */ role, text = '') {
  $(`th${role}note`).textContent = text;
  $(`th${role}noterow`).hidden = !text;
  if (text) $('live').textContent = text;
}

/** The three colours a theme is made of, in the order the pane shows them.
 *
 *  Ground, then panel, then text: outside in, which is how the eye reads a board
 *  and how a person builds one.
 */
/** @type {('bg' | 'panel' | 'text')[]} */
const COLOUR_ROLES = ['bg', 'panel', 'text'];

/** Say why a colour was refused, or clear it.
 *
 *  One slot for all three wells, unlike the font notes: the refusal is never about
 *  the well you touched, it is about the contrast between the ground and the text,
 *  so a sentence under one of them would be pointing at the wrong control.
 *  Announced as well as shown, for the reason [`noteFor`] gives.
 */
function noteColour(text = '') {
  $('thcolournote').textContent = text;
  $('thcolournoterow').hidden = !text;
  if (text) $('live').textContent = text;
}

/** Apply one hand-tuned colour, or say why not.
 *
 *  **Refused rather than corrected, in two different ways.** A spelling that is not
 *  a colour never reaches `setTheme`: it would fall back to the stored value there
 *  and the board would silently keep what it had while the box showed something
 *  else. A colour that *is* readable as a colour but leaves the board unreadable is
 *  `setTheme`'s own refusal, and it returns the sentence.
 *
 *  Either way the controls are re-rendered from the theme, so what the wells show
 *  is what the board is — the one property that makes a refusal legible at all.
 */
function applyColour(/** @type {'bg' | 'panel' | 'text'} */ role, /** @type {string} */ value) {
  const rgb = Palette.parseHex(value);
  if (!rgb) {
    noteColour(`"${value}" is not a colour. Six hex digits, like #1E1E1E.`);
    /* The wells alone, not `showTheme`: re-rendering the whole pane would put the
       box you are correcting back to the applied value mid-keystroke, which is the
       same trap the font row's note describes. */
    return;
  }
  const refused = setTheme({ [role]: Palette.toHex(rgb), custom: true });
  noteColour(refused ?? '');
  showTheme();
}

/** The whole appearance half, rendered from the theme.
 *
 *  **Everything, every time, and that is the fix for a real defect.** This used to
 *  redraw the preset and the three colour rows alone, so pressing Reset left the
 *  font select naming a face the board was no longer using and the size readouts
 *  showing numbers nobody had — and picking that same entry again fired no `change`,
 *  so the control could not be made true. A renderer that covers part of a pane is
 *  a renderer that will disagree with it.
 */
function showTheme() {
  ctl('thpreset').value = currentPreset() ?? 'custom';
  /* The wells follow the dropdown rather than `theme.custom`, so the one thing
     that decides whether they are reachable is the thing the user just picked.
     They are the same answer except for a board hand-tuned by an older build,
     which reads as `custom` here and gets its wells. */
  const custom = ctl('thpreset').value === 'custom';
  for (const role of COLOUR_ROLES) {
    $(`th${role}row`).hidden = !custom;
    // The well takes `#rrggbb` and nothing else, and the theme is normalised to
    // exactly that on the way in, so neither control needs to defend itself here.
    ctl(`th${role}well`).value = theme[role];
    ctl(`th${role}hex`).value = theme[role];
  }
  if (!custom) noteColour();
  /* The slider goes with the wells. Opacity is one of the four things a theme is,
     and every preset carries its own — so leaving it reachable under a preset
     would let you drag the board away from the theme the dropdown still names. */
  $('thopacityrow').hidden = !custom;
  const pct = Math.round(theme.opacity * 100);
  ctl('thopacity').value = String(pct);
  $('thopacityval').textContent = `${pct}%`;
  showTermScheme();
  ctl('thsyntax').value = theme.syntax;
  for (const { role, size, step } of ROLES) {
    showFont(role);
    if (size && step) showSize(step, theme[size]);
  }
  // `setZoom` writes this too; said here so the renderer covers all six controls
  // rather than covering five and relying on something else for the sixth.
  showSize('fs', uiPx(), UI_PX_MIN, UI_PX_MAX);
  showPreviews();
}

/* ---- tabs ---- */

/** What each tab is, and the one line that says how its settings apply. */
const TABS = {
  project: 'This checkout\'s badge in the rail and the panes. Applies the moment you pick it.',
  theme: 'How this window looks. Applies the moment you touch it, and is kept in this browser.',
  git: 'This checkout\'s config. A draft until Save; the upstream ref and the remote also restart the daemon.',
  tracker: 'This checkout\'s config. A draft until Save.',
  reviews: 'This checkout\'s config. A draft until Save.',
  agent: 'This checkout\'s config. A draft until Save.',
  processes: 'This checkout\'s config. A draft until Save, and a save restarts the daemon.',
  other: 'For the whole app. Wheel speed applies at once and is kept in this browser; the usage ping applies at once; a feature applies when the app next starts.',
  voice: 'This Mac only. Nothing leaves it: the model runs here, the audio is deleted once it is transcribed, and a long transcript stays in the folder below.',
};
const TAB_KEY = 'orch.settings.tab';

/** The tab to open on: the last one you were on, kept in this browser. */
function currentTab() {
  try {
    const t = localStorage.getItem(TAB_KEY);
    if (t && t in TABS) return t;
  } catch (e) { /* storage refused: the first tab is a fine answer */ }
  return 'theme';
}

function showTab(/** @type {string} */ tab) {
  for (const b of document.querySelectorAll('#settings .settings-tab')) {
    const on = /** @type {HTMLElement} */ (b).dataset.tab === tab;
    b.setAttribute('aria-selected', String(on));
    b.setAttribute('tabindex', on ? '0' : '-1');
  }
  $('setprojects').querySelector('[data-open]')?.setAttribute('aria-selected', String(tab === 'project'));
  let lead = true;
  for (const sec of document.querySelectorAll('#settings .settings-sec')) {
    const el = /** @type {HTMLElement} */ (sec);
    el.hidden = el.dataset.tab !== tab;
    // The first section a tab shows carries no gap above its heading; which one
    // that is depends on the tab, so it is marked rather than left to a selector.
    el.classList.toggle('lead', !el.hidden && lead);
    if (!el.hidden) lead = false;
  }
  // A project tab names its project, now that there can be several to choose.
  $('settabnote').textContent = (TABS[/** @type {keyof typeof TABS} */ (tab)] ?? '')
    .replace('This checkout\'s', `${target().name}'s`);
  $('settings').dataset.tab = tab;
  /** @type {HTMLElement} */ ($('settings').querySelector('.settings-card')).scrollTop = 0;
  try { localStorage.setItem(TAB_KEY, tab); } catch (e) { /* kept for this page only */ }
  // A preview opened in a hidden tab had no box to measure; this one is showing now.
  showPreviews();
}

/** Both samples, whichever of them is on screen. */
function showPreviews() {
  showTermDemo();
}

/* What an agent pane prints on an ordinary afternoon: a prompt with a branch, a
   build, a pass and a failure, a warning, a tool line in bold with a dim tail, and
   the bright half of the palette, which the swatch's dots never showed. */
const DEMO = [
  '\x1b[?25l\x1b[2m~/orchestrator\x1b[0m \x1b[35mfeature/kanban-pane\x1b[0m $ cargo test relocate',
  '   \x1b[1;32mCompiling\x1b[0m orchd v2026.9.30',
  'test relocate::a_pass_travels_with_its_branch ... \x1b[32mok\x1b[0m',
  'test relocate::a_swap_that_cannot_finish ... \x1b[1;31mFAILED\x1b[0m',
  '\x1b[33mwarning\x1b[0m: unused variable: `was` \x1b[2m--> src/relocate.rs:212\x1b[0m',
  '\x1b[1m> Read\x1b[0m(crates/orchd/src/relocate.rs) \x1b[90m· 1,063 lines\x1b[0m',
  '\x1b[91mred \x1b[92mgreen \x1b[93myellow \x1b[94mblue \x1b[95mmagenta \x1b[96mcyan \x1b[97mwhite\x1b[0m',
];

/** @type {any} */
let demo = null;

/** Draw the sample in the terminal's own font, size and colours.
 *
 *  Opened on the first paint with the pane showing, because xterm measures its
 *  cells when it opens and a `display:none` box has none to measure. After that
 *  the same instance takes each change, so it never rebuilds under the pointer. */
function showTermDemo() {
  const host = $('thtermdemo');
  // Nothing to measure in a hidden pane or a hidden tab, and xterm measures its
  // cells once, when it opens.
  if (!host || host.offsetParent === null) return;
  const colours = Palette.termColours(theme, theme.term);
  host.style.background = colours.background;
  const options = {
    theme: colours,
    fontFamily: fontStack('mono'),
    fontSize: theme.termSize,
    lineHeight: 1.25,
  };
  if (demo) {
    Object.assign(demo.options, options);
    return;
  }
  demo = new Terminal({
    ...options, rows: DEMO.length, cols: 96, disableStdin: true,
    cursorBlink: false, scrollback: 0,
  });
  demo.open(host);
  demo.write(DEMO.join('\r\n'));
}

/** One size readout, and its two buttons at the ends of its own range.
 *
 *  The interface range is narrower than the other two and not ours to widen: it is
 *  the board scale, whose bounds keep the rail's own columns from collapsing.
 */
function showSize(/** @type {string} */ step, /** @type {number} */ px, min = SIZE_MIN, max = SIZE_MAX) {
  $(`${step}val`).textContent = `${px}px`;
  ctl(`${step}down`).disabled = px <= min;
  ctl(`${step}up`).disabled = px >= max;
}

/** Fill one role's dropdown: the vendored faces, whatever resolves here, and
 *  "Other…".
 *
 *  The vendored ones come first and are labelled plainly, because they are the
 *  only families certain to be there — everything under `detected` is a name this
 *  machine answered to, which is not the same as a name it has.
 */
function fillFonts(/** @type {import('./theme.js').Role} */ role) {
  const sel = ctl(`th${role}`);
  if (sel.options.length) return;
  const want = role !== 'ui';
  const group = (/** @type {string} */ label, /** @type {(string | { key: string, label: string })[]} */ names, /** @type {(name: any) => string} */ value) => {
    if (!names.length) return;
    const g = el('optgroup');
    g.label = label;
    for (const n of names) {
      const o = el('option', null, typeof n === 'string' ? n : n.label);
      o.value = value(n);
      g.appendChild(o);
    }
    sel.appendChild(g);
  };
  group('Bundled', Object.entries(FONTS).filter(([, f]) => f.mono === want).map(([k, f]) => ({ key: k, label: f.label })),
    (/** @type {{ key: string }} */ n) => n.key);
  group('On this machine', detectedFonts()[want ? 'mono' : 'sans'], (/** @type {string} */ n) => `custom:${n}`);
  const other = el('option', null, 'Other\u2026');
  other.value = 'other';
  sel.appendChild(other);
}

/** Show the terminal's palette, and preview it on the ground it will sit on.
 *
 *  **The eight normal hues, not the sixteen.** The bright half is the same eight
 *  again in most schemes, and a strip of sixteen dots at 6px reads as a smear —
 *  what the preview is for is telling Gruvbox from Nord at a glance, which the
 *  normal eight already do.
 *
 *  Rebuilt rather than recoloured: eight children is cheaper to replace than to
 *  diff, and this runs once per theme change.
 */
function showTermScheme() {
  ctl('thterm').value = theme.term;
  const colours = Palette.termColours(theme, theme.term);
  const swatch = $('thtermsample');
  swatch.style.background = String(colours.background);
  swatch.replaceChildren(...HUES.map((hue) => {
    const dot = el('i');
    dot.style.background = String(colours[hue]);
    return dot;
  }));
}

/** The eight the swatch shows, in the order a terminal numbers them. */
const HUES = /** @type {const} */ ([
  'black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white',
]);

/** Show a role's current font, its preview, and its name box when it has one. */
function showFont(/** @type {import('./theme.js').Role} */ role) {
  const key = theme[role];
  const custom = typeof key === 'string' && key.startsWith('custom:');
  const sel = ctl(`th${role}`);
  // A `custom:` face the machine offered is in the list; one typed by hand is not,
  // and lands on "Other…" with its name in the box below.
  sel.value = [...sel.options].some((o) => o.value === key) ? key : (custom ? 'other' : key);
  // The *row* hides, never the input: hiding both leaves a control that is
  // display:none inside a visible row the moment the row is shown again.
  $(`th${role}customrow`).hidden = sel.value !== 'other';
  // From the theme, so a refused name is replaced by what is actually applied.
  ctl(`th${role}custom`).value = custom ? key.slice('custom:'.length) : '';
  // The preview wears the stack it is previewing, which is the only honest way to
  // show a family the page cannot verify it really has.
  $(`th${role}sample`).style.fontFamily = fontStack(role);
}

function setupSettings() {
  setZoom(Number(localStorage.getItem(ZOOM.key)) || ZOOM.def);
  setAppZoom(loadAppZoom());
  setWheel(loadWheel());

  $('gearbtn').onclick = (ev) => {
    ev.stopPropagation();
    if (settingsOpen()) closeSettings();
    else openSettings();
  };
  // Each names its chord, so the panel teaches the shortcut rather than replacing
  // it. `MOD_LABEL` because the modifier differs by platform.
  $('fsdown').title = `Smaller · ${MOD_LABEL} \u2212`;
  $('fsup').title = `Larger · ${MOD_LABEL} =`;
  // By the pixel the readout shows, not by the scale behind it: a step that moves
  // the number by one is the same control as the other two sizes, which is the whole
  // reason this reads in px.
  $('fsdown').onclick = () => { saveZoom(setUiPx(uiPx() - 1)); showTheme(); };
  $('fsup').onclick = () => { saveZoom(setUiPx(uiPx() + 1)); showTheme(); };
  // No chord for these: the keyboard map's own contract says a plain letter is
  // taken only where the idiom earns it, and nobody expects one for a wheel.
  // Back onto the step's grid, so a speed carried over from the old scale steps to
  // a round number rather than staying off it.
  const stepped = (/** @type {number} */ w) => Math.round(w * 10) / 10;
  $('wsdown').onclick = () => saveWheel(setWheel(stepped(wheelSpeed - WHEEL.step)));
  $('wsup').onclick = () => saveWheel(setWheel(stepped(wheelSpeed + WHEEL.step)));
  $('wsreset').onclick = () => saveWheel(setWheel(WHEEL.def));
  ctl('setping').onchange = () => void saveUsagePing();
  ctl('setrefine').onchange = () => void saveFeatures();
  ctl('setvoice').onchange = () => void saveVoice();
  $('setvoiceremove').onclick = () => void removeVoiceModel();
  ctl('thcompact').checked = railCompact();
  ctl('thcompact').onchange = () => setRailCompact(!!ctl('thcompact').checked);
  ctl('thbadges').checked = badgesAlways();
  ctl('thbadges').onchange = () => {
    setBadgesAlways(!!ctl('thbadges').checked);
    renderProjects();
  };
  /* A picked preset lands whole — the three colours and the opacity — because that
     is what a theme is now: a board at 72% is not Paper, so picking Paper has to
     put the slider back or the dropdown would be naming something the window is
     not. `setTheme` refuses a pair under the contrast floor, and every preset
     clears it, so the refusal is unreachable from this control by construction.

     `custom` is selectable now, and it is the one entry that applies no values:
     it unlocks the three wells below and leaves the board exactly as it is, which
     is why `theme.custom` is stored rather than derived — see `currentPreset`. */
  const presets = ctl('thpreset');
  for (const [key, p] of Object.entries(PRESETS)) presets.appendChild(el('option', null, p.label)).value = key;
  presets.appendChild(el('option', null, 'Custom')).value = 'custom';
  presets.onchange = (/** @type {Event} */ ev) => {
    const key = /** @type {HTMLSelectElement} */ (ev.target).value;
    const p = PRESETS[/** @type {keyof typeof PRESETS} */ (key)];
    noteColour();
    setTheme(p
      ? { bg: p.bg, panel: p.panel, text: p.text, opacity: p.opacity, custom: false }
      : { custom: true });
    showTheme();
  };

  /* The board's own palette first and by name, then the schemes. `board` is not in
     `TERM_SCHEMES` — it is the absence of one — so the option is written here the
     way `custom` is written into the theme dropdown above it.

     No refusal path: a scheme is a fixed table that cleared the contrast floor at
     check time, where the three wells take whatever you drag them to. */
  const schemes = ctl('thterm');
  schemes.appendChild(el('option', null, 'Board')).value = Palette.TERM_BOARD;
  for (const [key, s] of Object.entries(Palette.TERM_SCHEMES)) {
    schemes.appendChild(el('option', null, s.label)).value = key;
  }
  schemes.onchange = (/** @type {Event} */ ev) => {
    setTheme({ term: /** @type {HTMLSelectElement} */ (ev.target).value });
    showTermScheme();
  };
  // The same shape for code: the shipped colours first by name, then the schemes.
  const syntax = ctl('thsyntax');
  syntax.appendChild(el('option', null, 'Muted')).value = Palette.SYNTAX_MUTED;
  for (const [key, s] of Object.entries(Palette.SYNTAX_SCHEMES)) {
    syntax.appendChild(el('option', null, s.label)).value = key;
  }
  syntax.onchange = (/** @type {Event} */ ev) => {
    setTheme({ syntax: /** @type {HTMLSelectElement} */ (ev.target).value });
  };

  /* One handler for the three roles, each with a well and a hex box saying the
     same thing two ways. The well raises `input` while you drag, which is the
     point of a picker — you judge a ground against the board, not against a
     swatch — and the hex box raises `change`, because a half-typed `#1a` is not a
     refusal, it is somebody still typing. */
  for (const role of COLOUR_ROLES) {
    ctl(`th${role}well`).oninput = (/** @type {Event} */ ev) => {
      applyColour(role, /** @type {HTMLInputElement} */ (ev.target).value);
    };
    ctl(`th${role}hex`).onchange = (/** @type {Event} */ ev) => {
      applyColour(role, /** @type {HTMLInputElement} */ (ev.target).value.trim());
    };
  }

  for (const role of /** @type {import('./theme.js').Role[]} */ (['ui', 'mono', 'code'])) {
    fillFonts(role);
    ctl(`th${role}`).onchange = (/** @type {Event} */ ev) => {
      const v = /** @type {HTMLSelectElement} */ (ev.target).value;
      // "Other…" is a request to type a name, not a font: keep the face until one
      // arrives, and open the box.
      if (v === 'other') {
        $(`th${role}customrow`).hidden = false;
        ctl(`th${role}custom`).focus();
        return;
      }
      noteFor(role);
      setTheme({ [role]: v });
      showFont(role);
    };
    ctl(`th${role}custom`).onchange = (/** @type {Event} */ ev) => {
      const name = String(/** @type {HTMLInputElement} */ (ev.target).value).trim();
      // Said, not swallowed: a box still holding a name the board is not using is
      // a control disagreeing with the board and saying nothing about it.
      if (name && !validFontName(name)) {
        /* The note, and nothing else: re-rendering here would put the select back
           on the applied font and fold the row away — taking the box you are
           typing in with it, mid-correction. What you typed stays, the board keeps
           the font it has, and the sentence says which is which. */
        noteFor(role, `"${name}" is not a font name. Letters, digits, spaces, dots and hyphens.`);
        return;
      }
      noteFor(role);
      setTheme({ [role]: name ? `custom:${name}` : THEME_DEF_KEY[role] });
      showFont(role);
    };
  }

  /* One handler for the two px sizes, because they are the same control twice and
     the pane has already paid once for two spellings of one idea. */
  for (const { size, step } of ROLES) {
    // A `filter` does not narrow the element type, and `ui` has neither: its
    // size is the board zoom, set from the other pane.
    if (!size || !step) continue;
    const nudge = (/** @type {number} */ by) => { setTheme({ [size]: theme[size] + by }); showTheme(); };
    ctl(`${step}down`).onclick = () => nudge(-1);
    ctl(`${step}up`).onclick = () => nudge(1);
  }

  /* `input`, not `change`: the point of a slider here is watching the board move
     under it. Cheap enough — one `setProperty` of `--ground` per frame. */
  ctl('thopacity').oninput = (/** @type {Event} */ ev) => {
    setTheme({ opacity: Number(/** @type {HTMLInputElement} */ (ev.target).value) / 100 });
    showTheme();
  };
  /* Said once, at boot, because the window cannot become see-through while it is
     open — `transparent` is fixed when the window is built. The control still
     works: the value is stored and applies at the next launch. */
  if (!SEE_THROUGH) {
    $('thopacityhint').textContent = 'the window is solid — set see_through_window in host.json';
  }

  /* **The board zoom goes back too.** It is the interface size now — one of the six
     controls this button's hint promises — and it lives in its own store, so
     resetting the theme alone would have left the one appearance setting the pane
     still showed as changed. */
  $('threset').title = 'Theme, the three fonts and sizes, and the opacity';
  $('threset').onclick = () => {
    resetTheme();
    saveZoom(setZoom(ZOOM.def));
    for (const { role } of ROLES) noteFor(role);
    // The colour note goes too: Reset puts the shipped palette back, so a refusal
    // about the pair that was there is about a board that no longer exists.
    noteColour();
    showTheme();
  };
  showTheme();

  /* **Delegated, so a field added to the config half cannot be forgotten here.** It
     was a list of ids, and three fields were added to the markup without being
     added to it — so typing into any of them left `dirty` false, the foot said
     nothing, and `loadConfigInto` overwrote the draft on the next open. Exactly the
     silent loss the flag above exists to stop, reintroduced by an edit in another
     file.

     **Scoped to `[data-config]`, not to the pane.** Delegating to `#settings`
     itself was the first attempt and was worse than the list: the appearance half
     lives in the same element, so picking a theme or dragging the opacity slider
     marked the *config* unsaved — and `loadConfigInto` then refuses to re-read for
     the rest of the page's life, so the next open shows another checkout's values
     and Save writes them to this one.

     `change` as well as `input` because a checkbox raises only the first of those
     in some engines, and the process rows are rebuilt on every render — which is
     the other reason this cannot be per-node. Folding a row open is a click and
     raises neither, which is right: looking at a process is not editing it. */
  for (const ev of ['input', 'change']) {
    $('settings').addEventListener(ev, (e) => {
      if (/** @type {HTMLElement} */ (e.target).closest('[data-config]')) markDirty();
    });
  }
  /* The fields follow the source at once rather than at the next read: picking
     `custom` and finding nothing under it would read as the setting not working. */
  ctl('setrvsource').onchange = () => { promoted = false; showReviewSource(); };
  for (const id of RULE_FIELDS) {
    // `change` as well as `input`: a checkbox and a select raise only the first of
    // those in some engines, which is the reason the dirty listener above says.
    for (const ev of ['input', 'change']) ctl(id).addEventListener(ev, promoteOnEdit);
  }
  $('setdiscard').onclick = () => { dirty = false; void loadConfigInto(true); };
  $('setdiscard').title = 'Throw the unsaved edits away and read the config again';

  $('setclose').onclick = () => closeSettings();
  /* The previews follow every change to the theme, not only the ones that happen to
     repaint the whole pane: the scheme and font selects each repaint their own row,
     so the samples used to stand still until a size stepper was pressed. */
  onThemeChange(() => showPreviews());
  /* Arrow keys move along the tabs, the way a tab list is driven everywhere else;
     only the selected tab is in the Tab order, so Tab goes on into the pane. */
  projectTabs = /** @type {HTMLElement[]} */ ([...document.querySelectorAll('.settings-tab[data-project]')]);
  /* Up and down as well as left and right, now the tabs are a column. The list is
     read at the key press, because `renderProjects` moves the project tabs. */
  for (const b of /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#settings .settings-tab')])) {
    b.onclick = () => showTab(b.dataset.tab || 'theme');
    b.onkeydown = (e) => {
      const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1
        : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
      if (!step) return;
      e.preventDefault();
      const tabs = /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#settings .settings-tab')]);
      const next = tabs[(tabs.indexOf(b) + step + tabs.length) % tabs.length];
      if (!next) return;
      next.focus();
      showTab(next.dataset.tab || 'theme');
    };
  }
  /* Picking a session in the rail is going to that session, so the pane that sat
     over it gets out of the way. Not on the pick the app makes for you when a
     session ends: that is not you leaving the settings. An unsaved draft survives
     the close, the same as with Escape, because `dirty` keeps it. */
  onSelection((_id, auto) => {
    if (!auto && settingsOpen()) closeSettings();
  });

  $('setprocadd').onclick = () => {
    procDraft.push({
      name: '', command: '', ok_patterns: '', failure_patterns: '',
      restart: 'never', autostart: false, stop_command: '', open: true, was: null,
    });
    markDirty();
    renderProcs();
  };
  for (const [value, label] of Object.entries(AGENT_LABEL)) {
    $('setagent').appendChild(Object.assign(el('option', '', label), { value }));
  }
  $('setsave').onclick = saveSettings;
  $('setsave').title = 'Saves and applies. A change to the upstream ref, the remote or '
    + 'the main processes also restarts, because those are read at start; live sessions '
    + 'are resumed as they were when `auto_resume` is on.';

  /* **Nothing closes this pane by accident.** The gear, the X and Esc are the
     three ways out, and that is deliberate: what used to sit here was a captured
     `mousedown` on the document that put the panel away on any click outside it.
     That rule is left over from when settings floated over the window as a modal
     with a scrim — its backdrop was the way out, and the scrim clause was already
     deleted once for the same reason ("missing an input closed the panel").

     It fills the centre column now, so a click on the rail, the terminal, the
     drawer, a toast or a splitter is not a gesture at this panel at all.

     **And the three ways out no longer cost the draft.** They used to: `procDraft`
     and every form field lived in the DOM until Save, so Esc — the documented way
     out — threw away a half-typed worktree command with nothing said. `dirty` is
     what changed that; see it for the rest. */
}

export { settingsOpen as isOpen, openSettings as open, openProject, closeSettings as close, setupSettings as setup };
