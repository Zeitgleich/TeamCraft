// Service worker of the web client: wake-ups for pushes, shares from other apps, and the check that the app code is the
// release that was signed (docs/e2ee.md §9.3).
//
// Verification. `scripts/sign-web-release.sh` writes `release.json` (every file of the bundle with
// its SHA-256, signed with the release key) and puts the release public key into RELEASE_PUBLIC_KEY
// below. This worker then
//   - on install and on every update fetches release.json, checks the signature, fetches every listed
//     file, checks the hashes and only then stores them in a versioned cache and activates;
//   - except the parts of the app that load when first used (`lazy` in release.json, #334): those are
//     fetched and checked against the signed hash when a page first asks for one, and in the
//     background a little after a page (not a guest's meeting page) asked for the status, so they
//     work offline too; the ones only some people use (`on_demand`: the background effects'
//     segmentation and photos, #439) only when a page asks for them;
//   - serves the app from that cache, never from the network;
//   - keeps running the previous verified version if a new one does not verify, and tells the pages.
// A build without a pinned key (development) skips all of this and says so.
//
// Updates. Opening the app starts the newest release (#2707): before the app starts, the loading
// screen asks this worker (`fresh_check`, loader.js). The worker reads release.json past every cache,
// briefly; when it names another version, it has the browser fetch sw.js and install that release
// (the new worker verifies it as above), asks it to take over and the page reloads into it. Offline,
// a slow answer or an update that doesn't verify start the cached release as before. Pages already
// open keep their release: the new one waits for them until the user reloads (the page offers it),
// a page too old to keep working asks for it (bundle.rs), or every tab closed. Only a release a
// worker verified ever waits, so every switch lands on a signed release. Each page is served from
// the release it was loaded with, and a release's cache is kept while a page still uses it, so a
// page never mixes two releases.
//
// Push. The Rust half of the worker (teamcraft-web-sw: opens the sealed wake-up, builds the
// notification) is built by trunk; scripts/finish-sw.sh inlines its JS glue at the end of this file and
// names its wasm file in PUSH_WASM. The wasm is a file of the signed release, so it is only ever read
// from the verified cache. A build without the glue shows a generic notification.
// A member whose store moved to the encrypted SQLite store (store plans S6 and S7: the worker's pool
// on OPFS or the page's IndexedDB mirror) needs the push code with SQLite (teamcraft-push-sql,
// PUSH_SQL_WASM, glue as `wasm_bindgen_sql`): a file of the release that only such an account loads
// (`on_demand`), prefetched when a page says the store moved, fetched and checked within the push
// otherwise. Only if that fails the push is the generic notification.
//
// Limit: the browser fetches this file itself on update checks, outside the worker's control, so a
// server that replaces sw.js defeats the check. See e2ee.md §9.3 for what it does and does not give.

const RELEASE_PUBLIC_KEY = '__RELEASE_PUBLIC_KEY__';
// The release this script belongs to (sign-web-release.sh): every release's sw.js differs, so the
// browser installs it on an update check even when nothing else in this file changed.
const RELEASE_VERSION = '__RELEASE_VERSION__';
const IS_PINNED = !RELEASE_PUBLIC_KEY.startsWith('__');
const SIGNATURE_LABEL = 'teamcraft-web-release-v1\n';
const CACHE_PREFIX = 'teamcraft-release-';
// Files fetched at the same time while a release is installed.
const PARALLEL_DOWNLOADS = 4;
// Where a release's cache keeps its verified file list, for the files fetched later (no file of a
// release has this path).
const FILES_KEY = '/.release-files';
// And the files it fetches only when a page asks for them (`on_demand`), never in the background.
const ON_DEMAND_KEY = '/.release-on-demand';
// The lazily loaded files are fetched this long after a page loaded, so they don't compete with what
// the page itself loads first.
const WARM_DELAY_MS = 15 * 1000;
// Guests' meeting pages (`/meeting/<id>`, meetings.rs) and share-link download pages (`/f/<id>`,
// share_link.rs) never use the signed-in app: no background
// fetch for them. A member who opens one gets the files with the next other page.
const GUEST_PATH_PREFIXES = ['/meeting/', '/f/'];

const STATE_CACHE = 'teamcraft-sw-state';
// The verified status of a release that is installed but not active yet; it becomes `/state` on
// activation, so the running worker, restarted meanwhile, keeps serving its own release.
const PENDING_STATE = '/pending';
const PUSH_CONFIG_CACHE = 'teamcraft-push-config';
// The brand's colors of the last start (`brandTheme`).
const BRAND_THEME_CACHE = 'teamcraft-brand-theme';
const BRAND_THEME_PATH = '/api/v1/brand/theme.css';
const PUSH_WASM = '__PUSH_WASM__';
const PUSH_SQL_WASM = '__PUSH_SQL_WASM__';
// A fresh open's check (`freshCheck`): how long release.json may take before the cached release
// starts, and how long the newer release's install may take.
const FRESH_CHECK_TIMEOUT_MS = 3 * 1000;
const FRESH_INSTALL_TIMEOUT_MS = 90 * 1000;
// The OPFS directory of the SQL stores' pools (teamcraft-core `store::browser::sql_store`).
const SQL_POOLS_DIRECTORY = 'teamcraft-sql';
// The IndexedDB database of a store's mirror in the page, before the store's name (`sql_mirror`).
const PAGE_MIRROR_PREFIX = 'teamcraft-sql-page-';

// Sharing into the installed app (#208). The manifest declares this as a share target
// (share_target in the web manifest, brand.rs), so the share sheet posts here; so can a form on
// some site, which is why waiting shares are capped and the picker shows what came in. The content stays in
// this browser in a cache of its own until the signed-in page takes it (share_into.rs); nothing goes
// to the server. File bodies are the browser's blobs on disk, not held in memory.
const SHARE_PATH = '/share-target';
const SHARE_CACHE = 'teamcraft-share-inbox';
const MAX_SHARED_FILES = 10;
const MAX_SHARED_TEXT_CHARS = 64 * 1024;
// What may wait at once, so that a site posting forms here can't fill the disk.
const MAX_WAITING_SHARES = 5;
const MAX_WAITING_BYTES = 4 * 1024 * 1024 * 1024;
let shareQueue = Promise.resolve();
// A share nobody picked a conversation for goes after this long (plaintext at rest).
const SHARE_KEPT_MS = 7 * 24 * 60 * 60 * 1000;

let status = { state: IS_PINNED ? 'pending' : 'unsigned', version: '', key_fingerprint: '', reason: '' };
// Which release each page was loaded with (client ID -> { version, at }), and releases that were
// active once.
let releases = { clients: {}, retired: [] };
// A page is listed before the browser reports it as a client; until then it counts as alive.
const NEW_CLIENT_GRACE_MS = 60 * 1000;
// How long after a page's navigation started the pages that left are counted again.
const PRUNE_AFTER_NAVIGATION_MS = 3 * 1000;
// Where a page's video player reads a stream (#200, `streamFromPage`), and how long a read of a
// range may take: a slow link reads 2 MiB in that time, a page that is gone doesn't answer.
const MEDIA_STREAM_PREFIX = '/media-stream/';
const MEDIA_STREAM_READY = 'ready';
const MEDIA_READ_TIMEOUT_MS = 60 * 1000;
// A worker the browser stopped and started again has forgotten what it verified; the result is kept
// in a cache and read back before the first request is answered.
const restored = restoreStatus();

self.addEventListener('install', (event) => {
  event.waitUntil(IS_PINNED ? installVerified() : self.skipWaiting());
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      await restored;
      // The previous worker kept recording pages while this one waited.
      await restoreReleases();
      const previous = status.version;
      await adoptPendingStatus();
      if (previous && previous !== status.version && !releases.retired.includes(previous)) {
        releases.retired.push(previous);
      }
      // Caches of releases that were never active (a failed install) go now; retired ones only once
      // no page uses them.
      for (const name of await caches.keys()) {
        const version = name.slice(CACHE_PREFIX.length);
        if (name.startsWith(CACHE_PREFIX) && version !== status.version && !releases.retired.includes(version)) {
          await caches.delete(name);
        }
      }
      await pruneReleases();
      // Shares past their time go without waiting for another share to arrive.
      if (await caches.has(SHARE_CACHE)) await pruneShares(await caches.open(SHARE_CACHE));
      await self.clients.claim();
      await broadcast();
    })(),
  );
});

self.addEventListener('message', (event) => {
  // Only pages of this origin talk to the worker; anything else is ignored.
  if (event.origin !== self.location.origin || !event.source) return;
  const data = event.data || {};
  if (data.type === 'skip_waiting') {
    // Sent to the waiting worker: the user chose to reload, a page is too old to keep working, or a
    // fresh open found this release (sent by the active worker, `freshCheck`).
    event.waitUntil(self.skipWaiting());
  } else if (data.type === 'fresh_check' && event.ports[0]) {
    // A page that is just opening asks, before the app starts, whether a newer release is there.
    event.waitUntil(freshCheck(event.ports[0]));
  } else if (data.type === 'status') {
    // Every page asks once when it loaded: the moment to fetch the lazily loaded files.
    event.waitUntil(restored.then(() => event.source.postMessage(statusMessage())));
    if (IS_PINNED && !isGuestPage(event.source)) event.waitUntil(restored.then(() => warmLazyFiles(status.version)));
  } else if (data.type === 'push_probe') {
    // Whether the push code loads (tests, diagnostics): answers { type: 'push', ready, reason }.
    event.waitUntil(
      (hasPushCode() ? loadPush() : Promise.reject(new Error('this build has no push code')))
        .then(() => event.source.postMessage({ type: 'push', ready: true, reason: '' }))
        .catch((error) => event.source.postMessage({ type: 'push', ready: false, reason: reasonOf(error) })),
    );
  } else if (data.type === 'push_database' && typeof data.name === 'string') {
    event.waitUntil(rememberDatabase(data.name, typeof data.labels === 'string' ? data.labels : ''));
  } else if (data.type === 'push_store_probe') {
    // Which store a push would read and whether its code loads, as a push would (tests, diagnostics):
    // answers { type: 'push_store', kind, ready, reason, ms }.
    const started = Date.now();
    event.waitUntil(
      (async () => {
        const name = await databaseName();
        const code = name ? await pushCodeFor(name) : null;
        if (!code) throw new Error('no push code for this account');
        return code.pushStoreKind(name);
      })()
        .then((kind) => event.source.postMessage({ type: 'push_store', kind, ready: true, reason: '', ms: Date.now() - started }))
        .catch((error) =>
          event.source.postMessage({ type: 'push_store', kind: '', ready: false, reason: reasonOf(error), ms: Date.now() - started }),
        ),
    );
  } else if (data.type === 'push_store_moved') {
    // The account's store moved to SQLite: the push code that reads it is fetched now, so the first
    // push finds it ready. Answers { type: 'push_sql', ready, reason } (tests, diagnostics).
    event.waitUntil(
      prefetchPushSql()
        .then(() => event.source.postMessage({ type: 'push_sql', ready: true, reason: '' }))
        .catch((error) => event.source.postMessage({ type: 'push_sql', ready: false, reason: reasonOf(error) })),
    );
  }
});

self.addEventListener('fetch', (event) => {
  // Videos that play while they stream (#200): also in a development build.
  if (isMediaStream(event.request)) {
    event.respondWith(streamFromPage(event));
    return;
  }
  // Before everything else: a development build (no pinned key) takes shares too.
  if (isShare(event.request)) {
    event.respondWith(receiveShare(event.request));
    return;
  }
  if (!IS_PINNED) return;
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== 'GET' || url.origin !== self.location.origin) return;
  if (url.pathname === BRAND_THEME_PATH) {
    event.respondWith(brandTheme(event));
    return;
  }
  if (url.pathname.startsWith('/api/') || url.pathname === '/sw.js' || url.pathname === '/release.json') return;
  event.respondWith(
    restored.then(() => (status.state === 'verified' ? fromVerifiedCache(event, url) : fetch(request))),
  );
});

// A video's player in a page loads `/media-stream/<token>` and reads it in ranges as from a web
// server. The page's core reads each range from the encrypted blob and decrypts it (web_core.rs,
// `answer_media_read`); this worker only carries the bytes between the two, keeps nothing, and
// asks only the page whose player made the request. The token is random and names a stream that
// page opened; any other page, and any other address, gets nothing.
function isMediaStream(request) {
  const url = new URL(request.url);
  return request.method === 'GET' && url.origin === self.location.origin && url.pathname.startsWith(MEDIA_STREAM_PREFIX);
}

async function streamFromPage(event) {
  const token = new URL(event.request.url).pathname.slice(MEDIA_STREAM_PREFIX.length);
  // The page asks once whether this worker streams (an older one lets the request through).
  if (token === MEDIA_STREAM_READY) return new Response(null, { status: 204 });
  const range = requestedRange(event.request.headers.get('range'));
  if (!range) return new Response(null, { status: 416 });
  if (!/^[0-9a-f]{32}$/.test(token) || !event.clientId) return new Response(null, { status: 404 });
  const client = await self.clients.get(event.clientId);
  if (!client) return new Response(null, { status: 404 });
  const first = await askPage(client, { type: 'media_read', token, start: range.start });
  if (!isPart(first)) return new Response(null, { status: 502 });
  if (first.bytes.byteLength === 0 || first.start >= first.total) {
    return new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${first.total}` } });
  }
  // The whole range asked for, one read of the page after the other as the player takes them: a
  // player may not ask again after a short answer. A seek cancels the body, and no read follows.
  const last = range.end === null ? first.total - 1 : Math.min(range.end, first.total - 1);
  let at = first.start;
  let pending = first;
  const body = new ReadableStream(
    {
      async pull(controller) {
        const part = pending || (await askPage(client, { type: 'media_read', token, start: at }));
        pending = null;
        if (!isPart(part) || part.bytes.byteLength === 0 || part.start !== at) {
          controller.error(new Error('a read of the stream failed'));
          return;
        }
        const length = Math.min(part.bytes.byteLength, last - at + 1);
        controller.enqueue(new Uint8Array(part.bytes, 0, length));
        at += length;
        if (at > last) controller.close();
      },
    },
    { highWaterMark: 1 },
  );
  return new Response(body, {
    status: 206,
    headers: {
      'Content-Type': first.type,
      'Content-Length': String(last - first.start + 1),
      'Content-Range': `bytes ${first.start}-${last}/${first.total}`,
      'Accept-Ranges': 'bytes',
      'Cache-Control': 'no-store',
      'X-Content-Type-Options': 'nosniff',
    },
  });
}

// A page's answer to a read: { bytes, start, total, type }.
function isPart(answer) {
  return (
    !!answer &&
    !answer.error &&
    answer.bytes instanceof ArrayBuffer &&
    Number.isSafeInteger(answer.start) &&
    Number.isSafeInteger(answer.total) &&
    typeof answer.type === 'string'
  );
}

// `Range: bytes=<start>-[<end>]` as { start, end } (end included, or null); no header is the file from
// its start. Several ranges or a range from the end (players send neither) are refused.
function requestedRange(header) {
  if (header === null) return { start: 0, end: null };
  const match = /^\s*bytes=(\d+)-(\d*)\s*$/.exec(header);
  if (!match) return null;
  const start = Number(match[1]);
  const end = match[2] === '' ? null : Number(match[2]);
  if (!Number.isSafeInteger(start) || (end !== null && (!Number.isSafeInteger(end) || end < start))) return null;
  return { start, end };
}

// One question to a page over a port of its own; null when it doesn't answer in time.
function askPage(client, message) {
  return new Promise((resolve) => {
    const channel = new MessageChannel();
    const timer = setTimeout(() => resolve(null), MEDIA_READ_TIMEOUT_MS);
    channel.port1.onmessage = (event) => {
      clearTimeout(timer);
      resolve(event.data);
    };
    client.postMessage(message, [channel.port2]);
  });
}

function isShare(request) {
  if (request.method !== 'POST') return false;
  const url = new URL(request.url);
  return url.origin === self.location.origin && url.pathname === SHARE_PATH;
}

// Keeps what the system's share sheet sent and opens the app. A page of another site can post a form
// here too, so such a request is dropped; either way nothing is sent without the user picking a
// conversation and pressing send. A failure comes back to the page in the address (`share-failed`).
// One at a time, so that two posts at once can't both pass the caps.
function receiveShare(request) {
  const received = shareQueue.then(() => keepShare(request));
  shareQueue = received.catch(() => {});
  return received;
}

async function keepShare(request) {
  if (request.mode !== 'navigate' || isFromAnotherSite(request)) return Response.redirect('/', 303);
  const id = `${Date.now()}-${crypto.randomUUID()}`;
  const cache = await caches.open(SHARE_CACHE);
  try {
    await pruneShares(cache);
    const waiting = await waitingShares(cache);
    if (waiting.count >= MAX_WAITING_SHARES) return Response.redirect('/?share-failed', 303);
    let room = MAX_WAITING_BYTES - waiting.bytes;
    // The browser's own blob on disk first: a form navigation has no `content-length` to go by, and
    // a body that can't fit isn't parsed into files at all.
    const body = await request.blob();
    if (body.size > room) return Response.redirect('/?share-failed', 303);
    const headers = { 'content-type': request.headers.get('content-type') || '' };
    const form = await new Response(body, { headers }).formData();
    const text = (name) => {
      const value = form.get(name);
      return typeof value === 'string' ? value.slice(0, MAX_SHARED_TEXT_CHARS) : '';
    };
    const sent = form.getAll('files').filter((file) => file instanceof File);
    const files = [];
    for (const file of sent.slice(0, MAX_SHARED_FILES)) {
      if (file.size > room) continue;
      room -= file.size;
      const path = `/share/${id}/file/${files.length}`;
      await cache.put(path, new Response(file));
      files.push({ path, name: file.name, media_type: file.type, size: file.size });
    }
    const left_out = sent.length - files.length;
    const meta = { title: text('title'), text: text('text'), url: text('url'), files, left_out };
    // Last: a share without its list is incomplete, and the next share prunes it.
    await cache.put(`/share/${id}/meta`, new Response(JSON.stringify(meta)));
    return Response.redirect('/', 303);
  } catch (error) {
    await deleteShare(cache, id);
    return Response.redirect('/?share-failed', 303);
  }
}

// How many complete shares wait, and the bytes of their files.
async function waitingShares(cache) {
  const lists = (await cache.keys()).filter((key) => new URL(key.url).pathname.endsWith('/meta'));
  let bytes = 0;
  for (const key of lists) {
    const meta = await (await cache.match(key)).json();
    for (const file of meta.files) bytes += file.size || 0;
  }
  return { count: lists.length, bytes };
}

function isFromAnotherSite(request) {
  if (!request.referrer) return false;
  try {
    return new URL(request.referrer).origin !== self.location.origin;
  } catch (error) {
    return true;
  }
}

async function deleteShare(cache, id) {
  const prefix = `/share/${id}/`;
  for (const key of await cache.keys()) {
    if (new URL(key.url).pathname.startsWith(prefix)) await cache.delete(key);
  }
}

// Shares past their time, and pieces of one that was cut short (no list after a day).
async function pruneShares(cache) {
  const now = Date.now();
  const entries = (await cache.keys()).map((key) => new URL(key.url).pathname.split('/'));
  const ids = new Set(entries.map((parts) => parts[2]));
  const listed = new Set(entries.filter((parts) => parts[3] === 'meta').map((parts) => parts[2]));
  for (const id of ids) {
    const age = now - Number.parseInt(id, 10);
    if (!(age < SHARE_KEPT_MS) || (!listed.has(id) && age > 24 * 60 * 60 * 1000)) await deleteShare(cache, id);
  }
}

async function restoreStatus() {
  if (!IS_PINNED) return;
  try {
    const state = await caches.open(STATE_CACHE);
    const hit = await state.match('/state');
    if (hit) status = await hit.json();
    await restoreReleases();
  } catch (error) {
    // No stored state: the worker serves from the network until the next verified install.
  }
}

async function restoreReleases() {
  try {
    const known = await (await caches.open(STATE_CACHE)).match('/releases');
    if (known) releases = await known.json();
  } catch (error) {
    // Unknown pages only keep old releases longer.
  }
}

async function saveState(path, value) {
  await (await caches.open(STATE_CACHE)).put(path, new Response(JSON.stringify(value)));
}

// On activation: the release this worker installed becomes the one it serves.
async function adoptPendingStatus() {
  const state = await caches.open(STATE_CACHE);
  const pending = await state.match(PENDING_STATE);
  if (!pending) return;
  status = await pending.json();
  await saveState('/state', status);
  await state.delete(PENDING_STATE);
}

// The brand's colors, which `index.html` links before the first paint (docs/branding.md): nothing is
// painted until they are there, and on a phone the first request after a while can take seconds
// (#1465). The copy of the last start answers at once and this start's answer is kept for the next
// one, so nothing on the network holds back the first paint. Only colors, of the same origin; not
// part of the signed release, and the same with or without a verified release.
async function brandTheme(event) {
  const cache = await caches.open(BRAND_THEME_CACHE);
  const kept = await cache.match(BRAND_THEME_PATH, { ignoreVary: true });
  const fresh = fetch(event.request).then(async (response) => {
    if (response.ok) await cache.put(BRAND_THEME_PATH, response.clone());
    return response;
  });
  if (!kept) return fresh;
  event.waitUntil(fresh.catch(() => {}));
  return kept;
}

async function fromVerifiedCache(event, url) {
  const request = event.request;
  // Every page route (/, /meeting/<id>, /f/<id>) is the same app shell, of the current release.
  if (request.mode === 'navigate') {
    if (event.resultingClientId) event.waitUntil(rememberClient(event.resultingClientId));
    const shell = await (await caches.open(CACHE_PREFIX + status.version)).match('/index.html');
    return shell || notInRelease();
  }
  // Everything else from the release the page was loaded with; a page from before this worker
  // tracked releases may find its file in a retired release.
  const known = releases.clients[event.clientId];
  const versions = known ? [known.version] : [status.version, ...releases.retired.slice().reverse()];
  for (const candidate of versions) {
    const cache = await caches.open(CACHE_PREFIX + candidate);
    const hit = (await cache.match(url.pathname)) || (await fetchLazyFile(cache, url.pathname));
    if (hit) return hit;
  }
  return notInRelease();
}

// A file of the release that is fetched when first used (#334): downloaded and checked against the
// release's signed hash, then kept like the others. Null when the release doesn't list it.
async function fetchLazyFile(cache, pathname) {
  const files = await (await cache.match(FILES_KEY))?.json();
  const path = pathname.slice(1);
  if (!files || !Object.hasOwn(files, path)) return null;
  try {
    await storeVerified(cache, [cache], path, files[path]);
  } catch (error) {
    // Not what was signed: the pages warn like for a release that doesn't verify (the release
    // itself stays verified and keeps running; the part just doesn't load).
    if (error instanceof HashMismatch) await broadcast({ ...statusMessage(), state: 'rejected', reason: reasonOf(error) });
    throw error;
  }
  return cache.match(pathname);
}

// Answers a page that is opening (#2707) on `port`: `checking` at once (this worker runs; the page
// gives the rest its own time), then `current` (start the cached release), `updating` (a newer
// release installs; the page says so), then `ready` (it waits verified and was asked to take over:
// the page reloads on `controllerchange`) or `failed` (start the cached release). release.json only
// says that a release is there: whether it starts is decided by the new worker's install, which
// checks the signature and every hash as any install does. A page that stopped waiting
// (`fresh_cancel`, #2748) started the cached release: the new one is not asked to take over then, it
// waits for a reload as for any page in use. This event ends before the new worker activates: the
// browser activates it only once this worker has no event left running.
async function freshCheck(port) {
  let isCancelled = false;
  port.onmessage = (event) => {
    if (event.data && event.data.type === 'fresh_cancel') isCancelled = true;
  };
  const answer = (state) => port.postMessage({ type: 'fresh', state });
  answer('checking');
  try {
    if (!(await isNewerReleaseThere()) || isCancelled) return answer('current');
    if (!self.registration.waiting) {
      answer('updating');
      if (!(await withTimeout(installNewerRelease(), FRESH_INSTALL_TIMEOUT_MS))) return answer('failed');
    }
    const waiting = self.registration.waiting;
    if (!waiting) return answer('failed');
    if (isCancelled) return answer('current');
    waiting.postMessage({ type: 'skip_waiting' });
    answer('ready');
  } catch (error) {
    answer('failed');
  }
}

// Whether a newer release is there: one waits or installs already (the browser looks for one on
// every navigation, and often finds it first), or release.json, read past every cache, names a newer
// version. Forward only: an older or unreadable version is no reason to switch (a server can't roll
// a fresh open back to an old, signed release); an install of an older one fails (`installVerified`).
async function isNewerReleaseThere() {
  await restored;
  if (!IS_PINNED || status.state !== 'verified') return false;
  if (self.registration.waiting || self.registration.installing) return true;
  const latest = await withTimeout(latestReleaseVersion(), FRESH_CHECK_TIMEOUT_MS);
  return !!latest && releaseOrder(latest, status.version) > 0;
}

// How release `a` compares to `b` by their versions (semver: major.minor.patch, then a pre-release,
// which comes before its release): -1, 0 or 1; null when either isn't a version. Versions only ever
// move forward (#2707): a fresh open switches only to a newer one, an install of an older one fails.
function releaseOrder(a, b) {
  const parse = (text) => {
    const match = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(String(text));
    if (!match) return null;
    const core = match.slice(1, 4).map(Number);
    if (!core.every(Number.isSafeInteger)) return null;
    return { core, pre: match[4] === undefined ? [] : match[4].split('.') };
  };
  const left = parse(a);
  const right = parse(b);
  if (!left || !right) return null;
  for (let index = 0; index < 3; index++) {
    if (left.core[index] !== right.core[index]) return left.core[index] < right.core[index] ? -1 : 1;
  }
  // A release comes after its pre-releases.
  if (!left.pre.length || !right.pre.length) {
    return left.pre.length === right.pre.length ? 0 : left.pre.length ? -1 : 1;
  }
  for (let index = 0; index < Math.max(left.pre.length, right.pre.length); index++) {
    const x = left.pre[index];
    const y = right.pre[index];
    if (x === undefined) return -1;
    if (y === undefined) return 1;
    if (x === y) continue;
    const isNumberX = /^\d+$/.test(x);
    const isNumberY = /^\d+$/.test(y);
    if (isNumberX && isNumberY) return Number(x) < Number(y) ? -1 : 1;
    if (isNumberX !== isNumberY) return isNumberX ? -1 : 1;
    return x < y ? -1 : 1;
  }
  return 0;
}

// The version release.json names now, past every cache; null when it can't be read.
async function latestReleaseVersion() {
  try {
    const response = await fetch('/release.json', { cache: 'no-store' });
    if (!response.ok) return null;
    const manifest = await response.json();
    return typeof manifest.version === 'string' ? manifest.version : null;
  } catch (error) {
    return null;
  }
}

// Has the browser fetch sw.js, unless it installs one already, and waits for the worker it installs:
// true once it waits (verified), false when there is none (sw.js unchanged) or its install failed (it
// didn't verify).
async function installNewerRelease() {
  if (!self.registration.installing) await self.registration.update();
  const worker = self.registration.installing || self.registration.waiting;
  if (!worker) return false;
  return new Promise((resolve) => {
    const settle = () => {
      if (worker.state === 'redundant') resolve(false);
      else if (worker.state !== 'installing') resolve(true);
    };
    worker.addEventListener('statechange', settle);
    settle();
  });
}

// `promise`'s value, or null after `ms`.
function withTimeout(promise, ms) {
  return Promise.race([promise, new Promise((resolve) => setTimeout(() => resolve(null), ms))]);
}

function isGuestPage(client) {
  try {
    const { pathname } = new URL(client.url);
    return GUEST_PATH_PREFIXES.some((prefix) => pathname.startsWith(prefix));
  } catch (error) {
    return false;
  }
}

// Fetches the release's lazily loaded files that aren't cached yet, one at a time, after a delay.
// Failures are left for the page's own request (it retries, and says so when it can't).
// It stops as soon as a newer release waits (#1045): the browser activates a waiting worker only
// once this one has no event left running, so a warm-up kept the user's "Reload" from switching for
// as long as it ran.
let warming = null;
function warmLazyFiles(version) {
  if (status.state !== 'verified' || !version || newerReleaseWaits()) return Promise.resolve();
  if (!warming) {
    warming = (async () => {
      await Promise.race([new Promise((resolve) => setTimeout(resolve, WARM_DELAY_MS)), newerReleaseInstalled()]);
      const cache = await caches.open(CACHE_PREFIX + version);
      const files = await (await cache.match(FILES_KEY))?.json();
      const onDemand = new Set((await (await cache.match(ON_DEMAND_KEY))?.json()) || []);
      for (const path of Object.keys(files || {})) {
        if (newerReleaseWaits()) return;
        if (onDemand.has(path)) continue;
        if (!(await cache.match('/' + path))) await storeVerified(cache, [cache], path, files[path]);
      }
    })()
      .catch(() => {})
      .finally(() => {
        warming = null;
      });
  }
  return warming;
}

function newerReleaseWaits() {
  return !!self.registration.waiting;
}

// Resolves once a newer release finished installing (it then waits for the user's reload).
let onNewerRelease = [];
function newerReleaseInstalled() {
  return new Promise((resolve) => (newerReleaseWaits() ? resolve() : onNewerRelease.push(resolve)));
}

self.registration.addEventListener('updatefound', () => {
  const worker = self.registration.installing;
  if (!worker) return;
  worker.addEventListener('statechange', () => {
    if (worker.state === 'installed') for (const resolve of onNewerRelease.splice(0)) resolve();
  });
});

// Not part of the signed release: nothing the app needs. Let it fail instead of trusting the network.
function notInRelease() {
  return new Response('not part of the signed release', { status: 404 });
}

async function rememberClient(clientId) {
  releases.clients[clientId] = { version: status.version, at: Date.now() };
  await pruneReleases();
  // The page this one replaced (a reload, a switch to the new release) is still a client while the
  // navigation starts, so the first pass keeps its release; once it is gone, retired releases go.
  await new Promise((resolve) => setTimeout(resolve, PRUNE_AFTER_NAVIGATION_MS));
  await pruneReleases();
}

// Forgets pages that are gone and deletes retired releases no page uses any more. Pages whose release
// is unknown (loaded before this worker tracked releases) keep every retired release alive.
async function pruneReleases() {
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  const live = new Set(windows.map((client) => client.id));
  const now = Date.now();
  for (const [id, known] of Object.entries(releases.clients)) {
    if (!live.has(id) && now - known.at > NEW_CLIENT_GRACE_MS) delete releases.clients[id];
  }
  const hasUnknown = windows.some((client) => !(client.id in releases.clients));
  const used = new Set(Object.values(releases.clients).map((known) => known.version));
  if (!hasUnknown) {
    for (const version of releases.retired.filter((retired) => !used.has(retired))) {
      await caches.delete(CACHE_PREFIX + version);
    }
    releases.retired = releases.retired.filter((retired) => used.has(retired));
  }
  await saveState('/releases', releases);
}

async function installVerified() {
  try {
    await restored;
    const manifest = await verifiedManifest();
    // Forward only (#2707): a signed but older release (one with a known hole) never replaces the
    // running one, also not through the browser's own update checks. The same version (a rebuild
    // signed again) may.
    if (status.state === 'verified' && status.version && !(releaseOrder(manifest.version, status.version) >= 0)) {
      throw new Error(`release ${manifest.version} is not newer than the running ${status.version}`);
    }
    const cache = await caches.open(CACHE_PREFIX + manifest.version);
    // Files of the running release (or of an interrupted install of this one) that did not change are
    // taken over instead of downloaded again; their hash is checked like a download's.
    const sources = [cache];
    if (status.state === 'verified' && status.version && status.version !== manifest.version) {
      sources.push(await caches.open(CACHE_PREFIX + status.version));
    }
    // Kept first: an install that stops halfway resumes with it, and later fetches check against it.
    await cache.put(FILES_KEY, new Response(JSON.stringify(manifest.files)));
    await cache.put(ON_DEMAND_KEY, new Response(JSON.stringify([...manifest.onDemand])));
    const queue = Object.entries(manifest.files).filter(([path]) => !manifest.lazy.has(path));
    const worker = async () => {
      for (let next = queue.shift(); next; next = queue.shift()) await storeVerified(cache, sources, ...next);
    };
    await Promise.all(Array.from({ length: PARALLEL_DOWNLOADS }, worker));
    const verified = {
      state: 'verified',
      version: manifest.version,
      key_fingerprint: await keyFingerprint(),
      reason: '',
    };
    if (self.registration.active) {
      // An update: it waits until the user reloads or every tab closed, and serves nothing before.
      await saveState(PENDING_STATE, verified);
    } else {
      // The first install: nothing runs yet.
      status = verified;
      await saveState('/state', status);
      await self.skipWaiting();
    }
  } catch (error) {
    const unsupported = error && error.name === 'NotSupportedError';
    status = { ...status, state: unsupported ? 'unsupported' : 'rejected', reason: reasonOf(error) };
    await broadcast();
    // Unsupported browsers run the app unverified (and say so); a failed check keeps the old version.
    if (unsupported) await self.skipWaiting();
    else throw error;
  }
}

// One file of the release into the new cache: a matching copy from `sources`, else a download.
// Downloads may come from the HTTP cache (the page has just loaded the same immutable files, and the
// server's precompressed variants arrive decoded); the hash decides, and a mismatch is retried once
// from the network before the release is rejected.
async function storeVerified(cache, sources, path, expected) {
  const url = '/' + path;
  for (const source of sources) {
    const hit = await source.match(url);
    if (hit && (await sha256Hex(await hit.clone().arrayBuffer())) === expected) {
      if (source !== cache) await cache.put(url, hit);
      return;
    }
  }
  for (const mode of ['default', 'no-store']) {
    const response = await fetch(url, { cache: mode });
    if (!response.ok) throw new Error('missing file ' + path);
    if ((await sha256Hex(await response.clone().arrayBuffer())) === expected) {
      await cache.put(url, response);
      return;
    }
  }
  throw new HashMismatch('hash mismatch for ' + path);
}

class HashMismatch extends Error {}

async function verifiedManifest() {
  const response = await fetch('/release.json', { cache: 'no-store' });
  if (!response.ok) throw new Error('the release manifest is missing');
  const manifest = await response.json();
  const files = {};
  for (const path of Object.keys(manifest.files || {}).sort()) files[path] = manifest.files[path];
  const message = new TextEncoder().encode(SIGNATURE_LABEL + JSON.stringify({ files, version: manifest.version }));
  const key = await crypto.subtle.importKey('raw', fromBase64(RELEASE_PUBLIC_KEY), { name: 'Ed25519' }, false, ['verify']);
  const signature = fromBase64(manifest.signature || '');
  if (!(await crypto.subtle.verify({ name: 'Ed25519' }, key, signature, message))) {
    throw new Error('the release manifest is not signed by the release key');
  }
  if (!manifest.files['index.html']) throw new Error('the release has no index.html');
  // Which files wait until they are used is a hint outside the signature: every file is still checked
  // against its signed hash, whenever it is fetched.
  const onDemand = new Set((Array.isArray(manifest.on_demand) ? manifest.on_demand : []).filter((path) => path !== 'index.html'));
  const lazy = new Set([...(Array.isArray(manifest.lazy) ? manifest.lazy : []), ...onDemand].filter((path) => path !== 'index.html'));
  return { version: String(manifest.version), files, lazy, onDemand };
}

async function sha256Hex(bytes) {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  return Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

async function keyFingerprint() {
  return (await sha256Hex(fromBase64(RELEASE_PUBLIC_KEY))).slice(0, 32);
}

function fromBase64(text) {
  const binary = atob(text.replace(/-/g, '+').replace(/_/g, '/'));
  return Uint8Array.from(binary, (char) => char.charCodeAt(0));
}

// What pages (and the stored status) learn about a failure: the message only, never a stack.
function reasonOf(error) {
  return error instanceof Error ? error.message : 'unknown error';
}

function statusMessage() {
  return { type: 'bundle', ...status };
}

async function broadcast(message = statusMessage()) {
  for (const client of await self.clients.matchAll({ includeUncontrolled: true })) client.postMessage(message);
}

// ---- Push wake-ups ---------------------------------------------------------------------------------
// The push payload is sealed to this device (e2ee.md §7). The wasm half opens it with the device's push
// key, from the encrypted store of the account whose name the page left in PUSH_CONFIG_CACHE, and shows
// the notification. Without it the worker can only say that something arrived, never what.
let pushReady = null;

function hasPushCode() {
  return !PUSH_WASM.startsWith('__') && typeof wasm_bindgen === 'function';
}

function loadPush() {
  if (!pushReady) {
    pushReady = (async () => {
      await restored;
      let response;
      if (IS_PINNED) {
        if (status.state !== 'verified') throw new Error('no verified release');
        response = await (await caches.open(CACHE_PREFIX + status.version)).match('/' + PUSH_WASM);
      } else {
        response = await fetch('/' + PUSH_WASM);
      }
      if (!response) throw new Error('the push code is not part of the verified release');
      await wasm_bindgen({ module_or_path: await response.arrayBuffer() });
    })().catch((error) => {
      pushReady = null;
      throw error;
    });
  }
  return pushReady;
}

let pushSqlReady = null;
// The push code with SQLite failed for a push: logged once per worker, the pushes say "new message".
let hasReportedPushSqlFailure = false;

function hasPushSqlCode() {
  return !PUSH_SQL_WASM.startsWith('__') && typeof wasm_bindgen_sql === 'function';
}

// The push code with SQLite, from the verified release; fetched and checked against the signed hash
// when this worker's cache doesn't hold it yet (evicted, or a push before the prefetch).
function loadPushSql() {
  if (!pushSqlReady) {
    pushSqlReady = (async () => {
      const bytes = await pushSqlBytes();
      await wasm_bindgen_sql({ module_or_path: bytes });
    })().catch((error) => {
      pushSqlReady = null;
      throw error;
    });
  }
  return pushSqlReady;
}

async function pushSqlBytes() {
  await restored;
  if (!IS_PINNED) {
    const response = await fetch('/' + PUSH_SQL_WASM);
    if (!response.ok) throw new Error(`the push code with SQLite didn't load (${response.status})`);
    return response.arrayBuffer();
  }
  if (status.state !== 'verified') throw new Error('no verified release');
  const cache = await caches.open(CACHE_PREFIX + status.version);
  const response = (await cache.match('/' + PUSH_SQL_WASM)) || (await fetchLazyFile(cache, '/' + PUSH_SQL_WASM));
  if (!response) throw new Error('the push code with SQLite is not part of the verified release');
  return response.arrayBuffer();
}

// Puts the push code with SQLite into the verified cache (and this worker), ahead of the first push.
async function prefetchPushSql() {
  if (!hasPushSqlCode()) throw new Error('this build has no push code with SQLite');
  await loadPushSql();
}

// Whether the account's store moved to SQLite: OPFS holds its pool (the core's worker), or the
// page's IndexedDB mirror is there (the core in the page). Opens no file (the core's worker holds
// them) and no database. Where the browser can't list its databases: yes, since the push code with
// SQLite reads the sealed records too.
async function hasSqlStore(name) {
  return (await hasSqlPool(name)) || (await hasPageMirror(name));
}

async function hasPageMirror(name) {
  if (typeof indexedDB.databases !== 'function') return true;
  const databases = await indexedDB.databases();
  return databases.some((database) => database.name === PAGE_MIRROR_PREFIX + name);
}

async function hasSqlPool(name) {
  try {
    const root = await navigator.storage.getDirectory();
    const pools = await root.getDirectoryHandle(SQL_POOLS_DIRECTORY);
    await pools.getDirectoryHandle(name);
    return true;
  } catch (error) {
    if (error && error.name === 'NotFoundError') return false;
    // OPFS unavailable here: no store can be there.
    if (error && (error.name === 'SecurityError' || error instanceof TypeError)) return false;
    throw error;
  }
}

// The push code for the account's store: with SQLite once it moved there, else the plain one. Null
// when the build has none that can read it.
async function pushCodeFor(name) {
  if (await hasSqlStore(name)) {
    if (!hasPushSqlCode()) return null;
    try {
      await loadPushSql();
    } catch (error) {
      if (!hasReportedPushSqlFailure) {
        hasReportedPushSqlFailure = true;
        console.warn('the push code with SQLite did not load; pushes show a generic notification', error);
      }
      throw error;
    }
    return wasm_bindgen_sql;
  }
  if (!hasPushCode()) return null;
  await loadPush();
  return wasm_bindgen;
}

// The page also leaves the notification texts in the user's language (JSON, `NotificationLabels` in
// teamcraft-core): this worker has no translations, and no page may be open when a push arrives.
async function rememberDatabase(name, labels) {
  const cache = await caches.open(PUSH_CONFIG_CACHE);
  await cache.put('/push-database', new Response(name));
  await cache.put('/push-labels', new Response(labels));
}

async function notificationLabels() {
  const hit = await (await caches.open(PUSH_CONFIG_CACHE)).match('/push-labels');
  return hit ? (await hit.text()) || null : null;
}

// "New message" in the user's language for the fallback below; English without the page's labels.
async function newMessageText() {
  try {
    const labels = JSON.parse((await notificationLabels()) || '{}');
    if (typeof labels.new_message === 'string' && labels.new_message.trim()) return labels.new_message;
  } catch (error) {
    console.warn('notification labels unreadable', error);
  }
  return 'New message';
}

async function databaseName() {
  const hit = await (await caches.open(PUSH_CONFIG_CACHE)).match('/push-database');
  return hit ? hit.text() : null;
}

self.addEventListener('push', (event) => {
  event.waitUntil(showPush(event));
});

async function showPush(event) {
  try {
    const name = await databaseName();
    const code = name ? await pushCodeFor(name) : null;
    if (code) {
      const payload = event.data ? new Uint8Array(await event.data.arrayBuffer()) : new Uint8Array();
      await code.handlePush(name, payload, await notificationLabels());
      return;
    }
  } catch (error) {
    console.warn('push could not be opened', error);
  }
  // Browsers require a notification for every push; it says at least that a message came.
  await self.registration.showNotification('TeamCraft', {
    body: await newMessageText(),
    tag: 'teamcraft-wake-up',
    renotify: false,
  });
}

// The browser rotated or dropped the subscription. Where it handed no new one, subscribe again with
// the old one's key, then tell the server about the current subscription (the push code proves it
// with the device's push key, e2ee.md §7), so pushes don't go to the old one while no page is open.
// Open pages are told too; the page that owns the store registers it as usual.
self.addEventListener('pushsubscriptionchange', (event) => {
  event.waitUntil(renewSubscription(event));
});

async function renewSubscription(event) {
  try {
    const manager = self.registration.pushManager;
    const key = event.oldSubscription && event.oldSubscription.options.applicationServerKey;
    if (!event.newSubscription && !(await manager.getSubscription()) && key) {
      await manager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
    }
  } catch (error) {
    console.warn('push subscription not renewed', error);
  }
  try {
    const name = await databaseName();
    const code = name ? await pushCodeFor(name) : null;
    if (code) {
      const old = event.oldSubscription ? JSON.stringify(event.oldSubscription.toJSON()) : null;
      await code.handleSubscriptionChange(name, old);
    }
  } catch (error) {
    console.warn('renewed push subscription not sent to the server', error);
  }
  for (const client of await self.clients.matchAll({ type: 'window', includeUncontrolled: true })) {
    client.postMessage({ type: 'push_subscription_changed' });
  }
}

self.addEventListener('notificationclick', (event) => {
  event.waitUntil(clickNotification(event));
});

// The user closed a notification without opening it: a meeting's notice is reported, so the user's
// other phones take theirs down. Best effort; the push code does nothing for other notifications.
self.addEventListener('notificationclose', (event) => {
  event.waitUntil(closeNotification(event));
});

async function closeNotification(event) {
  try {
    const name = await databaseName();
    const code = name ? await pushCodeFor(name) : null;
    if (code) await code.handleNotificationClose(event, name);
  } catch (error) {
    console.warn('notification close not handled by the push code', error);
  }
}

async function clickNotification(event) {
  try {
    const name = await databaseName();
    const code = name ? await pushCodeFor(name) : hasPushCode() ? (await loadPush(), wasm_bindgen) : null;
    if (code) {
      await code.handleNotificationClick(event, name);
      return;
    }
  } catch (error) {
    console.warn('notification click not handled by the push code', error);
  }
  event.notification.close();
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  const open = windows.find((client) => 'focus' in client);
  if (open) await open.focus();
  else await self.clients.openWindow('/');
}

// ---- Generated glue --------------------------------------------------------------------------------
// scripts/finish-sw.sh puts the wasm-bindgen glue of teamcraft-web-sw here, and that of
// teamcraft-push-sql as `wasm_bindgen_sql`.
//__PUSH_GLUE__
//__PUSH_SQL_GLUE__
