// What is on the screen, by the address: the list, one session, or a page over both.
//
// **The list is always one step back.** A session replaces a session and never lies on
// top of one: a phone that stacks a page per notification makes you press back through all
// of them.

import * as archive from './archive.js';
import * as chat from './chat.js';
import * as host from './host.js';
import * as list from './list.js';
import * as pair from './pair.js';
import * as push from './push.js';
import { keepOnly } from './store.js';
import { $ } from './ui.js';

// A frame around this page could lay something over its buttons, and the header that
// forbids one cannot be set from a page.
if (window.top !== window.self) throw new Error('not in a frame');

/** Go to an address, or `back` to the list. */
function go(/** @type {string} */ to) {
  if (to === 'back') return back();
  if (location.hash === to) return route();
  // `pushState`, and not `location.hash = to`: WebKit takes the address the app was started
  // on as a reload. It then put that session in the place of the list, and the next step
  // back left the app.
  if (location.hash.length > 1) history.replaceState(null, '', to);
  else history.pushState(null, '', to);
  route();
}
function back() {
  const from = location.hash;
  history.back();
  // Nothing to go back to, in a tab that was opened on this address.
  setTimeout(() => {
    if (location.hash !== from) return;
    history.replaceState(null, '', '#');
    route();
  }, 300);
}

let was = '';
function route() {
  const [kind = '', a = '', b = ''] = location.hash.slice(1).split('/');
  const app = $('app');
  const paired = !!host.pairing && host.state !== 'gone';
  const page = !paired || kind === 'settings' || kind === 'a';
  const session = paired && ['s', 'p', 'n'].includes(kind);
  app.className = page ? 'on-page' : session ? 'in' : '';
  if (was && was !== app.className && !page) app.classList.add(session ? 'slide' : 'unslide');
  was = page ? 'on-page' : session ? 'in' : 'list';
  if (!page) {
    pair.close();
    $('page').replaceChildren();
  }

  if (!paired) pair.showPair();
  else if (kind === 'settings') pair.showSettings(() => go('back'));
  else if (kind === 'a') void archive.show(decodeURIComponent(a), go);
  else if (kind === 's') {
    list.opened(a);
    void push.seen(a);
    void chat.openSession(a);
  } else if (kind === 'p') {
    void chat.openSession(b);
    void archive.find(decodeURIComponent(a), b).then((past) => { if (past && location.hash.endsWith(b)) void chat.openSession(b, past).then(() => chat.sync(true)); });
  } else if (kind === 'n') chat.openFresh(a === 'main' ? 'main' : 'worktree', decodeURIComponent(b));
  if (!session) chat.close();
  list.draw();
}

list.wire(go);
chat.wire(go);
pair.wire(() => {
  history.replaceState(null, '', '#');
  route();
});
// `popstate`, because Chrome runs other code between a new address and its `hashchange`. An
// answer that came in between still saw the chat you had left, and went back to it.
addEventListener('popstate', route);

/** @type {typeof host.state} */
let stateWas = host.state;
host.onChange(() => {
  const turned = stateWas !== host.state;
  stateWas = host.state;
  if (turned && (host.state === 'gone' || location.hash === '#settings')) return route();
  list.draw();
  chat.update();
  if (turned && host.state === 'on') {
    void chat.sync(true);
    void push.renew();
    // A chat of a session that is gone has no row that leads to it.
    void keepOnly(new Set(host.list.checkouts.flatMap((c) => c.sessions).map((s) => s.id)));
  }
});

// A phone suspends the page in the background and drops what was sent meanwhile.
const awake = () => {
  if (document.hidden) return;
  host.wake();
  void chat.sync(true);
  if (location.hash.startsWith('#s/')) void push.seen(location.hash.slice(3));
};
document.addEventListener('visibilitychange', awake);
addEventListener('pageshow', (e) => { if (e.persisted) awake(); });
addEventListener('online', awake);

// The keyboard of iOS lies over the page instead of making it shorter.
const view = window.visualViewport;
const fit = () => {
  if (!view) return;
  document.documentElement.style.setProperty('--high', `${view.height}px`);
  scrollTo(0, 0);
};
view?.addEventListener('resize', fit);

// Started on a session, by a notification or a link: put the list under it.
if (location.hash.length > 1) {
  const at = location.hash;
  history.replaceState(null, '', '#');
  history.pushState(null, '', at);
}
if ('serviceWorker' in navigator) {
  void navigator.serviceWorker.register(pair.ownScript('sw.js')).catch(() => { /* it then needs a network to open */ });
  // A notification for a session while the app is open: go there as a press would.
  navigator.serviceWorker.addEventListener('message', ({ data }) => {
    if (typeof data?.open === 'string') go(`#s/${data.open}`);
  });
}
host.start();
route();
