/* The record button: a mic in the session's top bar, and what follows a Stop.
 *
 * The recording is the host's (`orchd_serve::voice`), not this page's: one at a
 * time for the whole app, owned by the session it started in. This module asks
 * the host what it is doing, draws that, and when a transcript is ready types it
 * into the owning session's prompt, unsent. Polled while something is under way,
 * and once at boot and whenever the settings change it; idle, it costs nothing.
 * A model download counts as under way, or the button would stay away until a
 * reload after an update that fetches a new one. */

import { EASE_OUT, leave, stillMotion, $, CHECKOUTS, activeCheckout, callHost, copyText, currentSession, getHost, reason, toast } from './core.js';
import * as Term from './term.js';

/** The host's last answer to `GET /api/host/voice`.
 *  @type {any} */
let state = null;
/** The next poll, while a recording or a transcription is under way. */
let poll = 0;
/** The session the button was last drawn for. @type {string | null} */
let drawnFor = null;
/** The pill's clock, while recording. */
let clock = 0;

/** The rail marks the row that records. It hears of a change here rather than being
 *  imported: a recording is the host's, so no snapshot moves when one starts. */
let onChange = () => {};
let announced = '';
export function changed(/** @type {() => void} */ fn) { onChange = fn; }

/** Which session is being recorded, for the whole app, or `null`. */
export function recording() {
  const rec = state?.recording;
  return rec?.state === 'recording'
    ? { checkout: /** @type {string} */ (rec.checkout), session: /** @type {string} */ (rec.session) }
    : null;
}

/** Ask the host again and redraw. */
export async function refresh() {
  clearTimeout(poll);
  try {
    state = await getHost('/api/host/voice');
  } catch (e) {
    // An older host without the route, or one that is restarting: no button.
    state = null;
  }
  await deliver();
  render();
  const r = state?.recording?.state;
  if (r === 'recording' || r === 'transcribing') poll = window.setTimeout(() => void refresh(), 1000);
  else if (state?.on && state.model?.state === 'downloading') poll = window.setTimeout(() => void refresh(), 5000);
}

/** Can this page show a record button at all? */
function usable() {
  return !!state && state.supported && state.on && state.window && state.model?.state === 'ready';
}

/** `m:ss`, or `h:mm:ss` past the hour. */
function elapsed(/** @type {number} */ ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  const two = (/** @type {number} */ n) => String(n).padStart(2, '0');
  const h = Math.floor(s / 3600);
  return h ? `${h}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}` : `${Math.floor(s / 60)}:${two(s % 60)}`;
}

/** "Transcribing 24 min", or seconds for a short one. */
function length(/** @type {number} */ seconds) {
  return seconds < 60 ? `${seconds} s` : `${Math.round(seconds / 60)} min`;
}

/** Draw the button for the session on screen. Called from the context bar's
 *  render as well as after each poll, so a session switch redraws it. */
export function render() {
  const box = $('ctxvoice');
  const s = currentSession();
  /* Motion is for a press in this session. A switch to another one shows that one's
     button as it is. */
  const same = !!s && drawnFor === s.id && !stillMotion();
  drawnFor = s?.id ?? null;
  const wide = box.getBoundingClientRect().width;
  const wasRec = !$('ctxrec').hidden;
  const rec = state?.recording;
  box.hidden = !usable() || !s;
  const mine = !!s && !!rec && rec.session === s.id && rec.checkout === activeCheckout().path;
  const isRecording = rec?.state === 'recording';
  $('ctxrec').hidden = !(isRecording && mine);
  const mic = /** @type {HTMLButtonElement} */ ($('ctxmic'));
  mic.hidden = isRecording && mine;
  if (same && wide && wasRec !== mic.hidden && !box.hidden) {
    for (const a of box.getAnimations()) a.cancel();
    const to = box.getBoundingClientRect().width;
    box.animate([{ width: `${wide}px`, overflow: 'hidden' }, { width: `${to}px`, overflow: 'hidden' }], { duration: 220, easing: EASE_OUT });
    (mic.hidden ? $('ctxrec') : mic).animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160 });
  }
  /* One recording for the app: another session's mic says whose it is rather
     than starting a second one. */
  const elsewhere = !!rec && (rec.state === 'recording' || rec.state === 'transcribing') && !mine;
  mic.disabled = elsewhere || !s?.alive;
  mic.title = elsewhere
    ? 'Another session is recording or transcribing'
    : 'Record, then put the transcript in this session\'s prompt, unsent';
  clearInterval(clock);
  if (isRecording && mine) {
    const tick = () => { $('ctxrectime').textContent = elapsed(Date.now() - rec.started_ms); };
    tick();
    clock = window.setInterval(tick, 1000);
  }
  const busy = $('voicebusy');
  const wasBusy = !busy.hidden;
  busy.hidden = !(rec?.state === 'transcribing' && mine);
  if (same && wasBusy && busy.hidden) leave(busy, { opacity: 0 });
  if (same && !wasBusy && !busy.hidden) {
    busy.animate([{ opacity: 0, transform: 'translate(-50%, 14px)' }, { opacity: 1, transform: 'translate(-50%, 0)' }],
      { duration: 220, easing: EASE_OUT });
  }
  if (!busy.hidden) $('voicebusywhat').textContent = `Transcribing ${length(rec.seconds)}`;
  const now = JSON.stringify(recording());
  if (now !== announced) {
    announced = now;
    onChange();
  }
}

async function start() {
  const s = currentSession();
  if (!s) return;
  try {
    const r = await callHost('/api/host/voice/start', { checkout: activeCheckout().path, session: s.id });
    if (state) state.recording = r.recording;
  } catch (e) {
    toast(`could not start recording: ${reason(e)}`, true);
  }
  void refresh();
}

async function stop() {
  try {
    const r = await callHost('/api/host/voice/stop');
    if (state) state.recording = r.recording;
  } catch (e) {
    toast(`could not stop recording: ${reason(e)}`, true);
  }
  void refresh();
}

/** A finished transcript goes into its session's prompt; a failure is said once.
 *  Either way the host is told, so the next poll does not deliver it again. */
async function deliver() {
  const rec = state?.recording;
  if (rec?.state !== 'done' && rec?.state !== 'failed') return;
  if (rec.state === 'failed') {
    toast(`the recording was not transcribed: ${rec.error}`, true);
  } else {
    const checkout = CHECKOUTS.find((c) => c.path === rec.checkout);
    /* The pane of the session that recorded, which is still open because the
       button was pressed in it. A session ended meanwhile has no pane left, and
       the text is offered on a toast instead of being dropped. */
    const pasted = !!checkout && Term.pasteInto(checkout, `session:${rec.session}`, rec.text);
    if (!pasted) {
      toast('the transcript is ready, but its session is gone', false, {
        label: 'Copy',
        run: async () => { await copyText(rec.text); },
      });
    }
    // A system channel that heard nothing is a refused permission, not a fact.
    if (rec.note) toast(rec.note, true);
  }
  try {
    await callHost('/api/host/voice/ack');
    state.recording = { state: 'idle' };
  } catch (e) { /* the next poll tries again */ }
}

export function setup() {
  $('ctxmic').onclick = () => void start();
  $('ctxrecstop').onclick = () => void stop();
  void refresh();
}
