// The app's own files, kept on the phone, so it opens with no network and shows what it
// has. Nothing else goes through here: the relay is another origin.
//
// `tools/phone-site.mjs` fills these two in. A page on the version before keeps running
// on what it loaded, and the next start is the new one.
const VERSION = 'dev';
/** @type {string[]} */
const FILES = [];

const sw = /** @type {any} */ (self);
const NAME = `orchd-${VERSION}`;

sw.addEventListener('install', (/** @type {any} */ e) => {
  // Past the browser's own cache: that one may still hold a file of the version before.
  e.waitUntil(caches.open(NAME).then((c) => c.addAll(FILES.map((f) => new Request(f, { cache: 'reload' })))).then(() => sw.skipWaiting()));
});
sw.addEventListener('activate', (/** @type {any} */ e) => {
  e.waitUntil(caches.keys()
    .then((names) => Promise.all(names.filter((n) => n.startsWith('orchd-') && n !== NAME).map((n) => caches.delete(n))))
    .then(() => sw.clients.claim()));
});
sw.addEventListener('fetch', (/** @type {any} */ e) => {
  if (e.request.method !== 'GET' || new URL(e.request.url).origin !== location.origin) return;
  e.respondWith(caches.open(NAME)
    .then((c) => c.match(e.request.mode === 'navigate' ? './' : e.request, { ignoreSearch: true }))
    .then((had) => had ?? fetch(e.request)));
});

// Always shown, also over the session that is on the screen: iOS takes the permission from
// an app that gets one and shows nothing. The desktop sends none for a chat you read.
sw.addEventListener('push', (/** @type {any} */ e) => {
  const { session, title, body } = e.data.json();
  e.waitUntil(sw.registration.showNotification(title, {
    body, icon: 'icons/192.png', badge: 'icons/badge.png', data: { session },
    // One for each session, which sounds again when it is another one.
    ...(session && { tag: session, renotify: true }),
  }));
});
sw.addEventListener('notificationclick', (/** @type {any} */ e) => {
  e.notification.close();
  const { session } = e.notification.data ?? {};
  e.waitUntil(sw.clients.matchAll({ type: 'window' }).then((/** @type {any[]} */ open) => {
    const [app] = open;
    if (!app) return sw.clients.openWindow(session ? `./#s/${session}` : './');
    if (session) app.postMessage({ open: session });
    return app.focus();
  }));
});
