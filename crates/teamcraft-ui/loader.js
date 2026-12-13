// Trunk initializer of the web client: drives the loading screen of index.html while the wasm loads
// and starts, and removes it once the app shows its first real view.
//
// The screen itself is plain HTML and CSS, so it is painted before this runs, with the TeamCraft mark
// assembling and typing. This adds what needs script: the saved theme, the brand's name as the page
// title, download progress, an error with a retry button, and the handover. The screen stays while the
// app checks the session and opens the account's data, until the app says its first view is there
// (startup.rs): the sign-in card, then the mark flies into the card's TeamCraft mark (issue #463), or
// the chat, which the screen crossfades into. One screen from the start to the app, no card between.
// Its texts are the `loader-*` messages of
// i18n/*.ftl, which scripts/finish-loader.sh puts into init.js as `globalThis.teamcraftLoaderTexts`
// (this file is pinned by its integrity value, init.js is not).

// The same keys the app uses (settings.rs, auth/config.rs, teamcraft-client-api brand.rs).
const KEY_THEME = 'teamcraft.theme';
const KEY_LOCALE = 'teamcraft.locale';
const KEY_SERVER_URL = 'teamcraft.server_url';
const BRAND_CACHE_PREFIX = 'teamcraft.brand:';
const BRAND_PATH = '/api/v1/brand';
// Set when the page goes while the screen is still up: a reload with single sign-on goes to the
// identity provider and comes back as a second page load. That load shows the mark as it was left,
// not assembling again, so the two loads read as one screen.
const KEY_LEFT_AT = 'teamcraft.loader_left_at';
const RESUME_WINDOW_MS = 10000;
const MAX_NAME_CHARS = 64;
// The app's signal that its first view is on screen (startup.rs): an attribute on <html>, and an event.
const FIRST_VIEW_ATTRIBUTE = 'data-first-view';
const FIRST_VIEW_EVENT = 'teamcraft-first-view';
// A session check that takes this long (a slow server, the identity provider) says so under the bar.
const STATUS_AFTER_MS = 2500;
// The app has not shown a view this long after it started: the screen goes anyway, so it can never
// stick (the app's own screens show what it is waiting for).
const FIRST_VIEW_TIMEOUT_MS = 15000;
// The plain fade of style/loader.css (`.is-done`), for reduced motion.
const FADE_MS = 180;
// The handover onto the sign-in card: the mark moves across the screen (a strong ease-in-out, as the
// app's moves) and lands on the card's TeamCraft mark, which swaps in for the last frames.
const FLIGHT_MS = 560;
const FLIGHT_EASING = 'cubic-bezier(0.77, 0, 0.175, 1)';
const CROSSFADE_AT = 0.8;
// Anything else (the chat, a card without the mark): the mark rises towards the viewer and fades
// while the backdrop fades into the app.
const DEPART_MS = 320;
const DEPART_BLUR = 'blur(3px)';
// The backdrop's fade (`.is-handing-over::before` in style/loader.css: 120 ms delay, 420 ms), which
// outlasts the departure: the screen stays until it is through, so the backdrop never cuts out.
const BACKDROP_FADE_MS = 540;
// The screen is hidden first and removed two frames later; a hidden tab draws no frames.
const REMOVE_FALLBACK_MS = 100;
const EMPHASIZED_EASING = 'cubic-bezier(0.05, 0.7, 0.1, 1)';
// The screen goes this long after the first view even if the handover never finishes (a hidden
// tab, an error): the assembly wait, the images, two frames and the flight, with room for a slow
// device.
const HANDOVER_TIMEOUT_MS = 2500;
// The handover waits for the mark to finish assembling, but never longer than this.
const MAX_ASSEMBLY_WAIT_MS = 900;
// ... and for the card's brand images, so the brand does not pop in after the mark landed.
const MAX_IMAGE_WAIT_MS = 400;
// The sign-in card's TeamCraft mark: alone without a server brand, in the product's tile beside
// the brand's otherwise (login.rs).
const MARK_TARGET = '.auth-brand .auth-product-icon';
const CARD_BRAND = '.auth-brand';
// Beside the product's tile, the server brand's tile: it slides out from behind the product's as
// the mark lands.
const BRAND_TILE = '.auth-tile-brand';
const BRAND_TILE_MS = 420;
// Opening the app starts the newest release (#2707, sw.js `freshCheck`): the service worker says it
// checks within this long (it may have to start first), else the cached release starts ...
const FRESH_ANSWER_MS = 4000;
// ... and then whether a newer one is there. It gives release.json 3 s itself
// (FRESH_CHECK_TIMEOUT_MS); this only covers a worker that stops meanwhile. Two separate waits
// (#2748): one that also covered the worker's start and its own 3 s ran out under load while the
// worker was still within its time.
const FRESH_DECISION_MS = 6000;
// A newer release installs (downloads, checks the signature and every hash) for at most this long.
const FRESH_INSTALL_MS = 95000;
// It took over and the page reloads; if it doesn't take over in this time, the cached release starts.
const FRESH_TAKEOVER_MS = 15000;
// A tab that just reloaded into a newer release doesn't check again for this long: a switch that
// came back on the old release doesn't loop.
const KEY_FRESH_SWITCH = 'teamcraft.fresh_switch_at';
const FRESH_SWITCH_GAP_MS = 60000;

// The warning in the browser's developer console against self-XSS: someone who pastes a stranger's
// script here gives it their session and their (encrypted) messages' keys. English only: it is for
// people who open the console, not UI text.
const CONSOLE_WARNING_TITLE_STYLE = 'color: #2f6bff; font-size: 56px; font-weight: 800; line-height: 1.2;';
const CONSOLE_WARNING_DANGER_STYLE = 'color: #e5232e; font-size: 18px; font-weight: 700;';
const CONSOLE_WARNING_TEXT_STYLE = 'font-size: 15px;';

function warnAgainstPastingCode() {
  try {
    console.log('%cStop!', CONSOLE_WARNING_TITLE_STYLE);
    console.log(
      '%cIf someone told you to copy and paste something here, you are almost certainly being scammed.',
      CONSOLE_WARNING_TEXT_STYLE,
    );
    console.log(
      '%cPasting anything in here can give attackers access to your TeamCraft account and your messages.',
      CONSOLE_WARNING_DANGER_STYLE,
    );
    console.log('%cUnless you understand exactly what you are doing, close this window and stay safe.', CONSOLE_WARNING_TEXT_STYLE);
  } catch {
    // No console to write to (a locked-down embedder): nothing to warn.
  }
}

export default function loader() {
  warnAgainstPastingCode();
  const root = document.getElementById('tc-loader');
  if (root) resumeIfLeft(root);
  return {
    onStart: () => {
      if (!root) return;
      // Script runs, so progress and errors come from here; the script-free reload is not needed.
      root.querySelector('.tc-loader-reload')?.remove();
      applyTheme();
      applyBrandName();
      const label = text('loader-loading');
      if (label) root.setAttribute('aria-label', label);
    },
    beforeStart: () => startNewestRelease(root),
    // `total` is the size of the wasm as built (trunk puts it in), not the Content-Length, which is
    // the compressed size when the server or a proxy compresses.
    onProgress: ({ current, total }) => {
      if (!root || !total || current > total) return;
      root.classList.add('has-progress');
      root.style.setProperty('--tc-loader-progress', String(current / total));
      if (current === total) root.classList.add('is-starting');
    },
    onComplete: () => {},
    onSuccess: () => {
      if (root) awaitFirstView(root);
    },
    onFailure: (error) => {
      console.error('the app could not be loaded', error);
      if (root) showFailure(root);
    },
  };
}

// Asks the service worker whether a newer verified release is there before the app starts, and
// reloads into it (#2707). Resolves to start the cached release: no worker (first visit, the desktop
// app, a browser without one), no newer release, offline, a slow answer, or an update that didn't
// verify. Never resolves when the page reloads.
async function startNewestRelease(root) {
  const workers = navigator.serviceWorker;
  const controller = workers && workers.controller;
  if (!controller) return;
  const switchedAt = Number(sessionValue(KEY_FRESH_SWITCH, null));
  if (switchedAt && Date.now() - switchedAt < FRESH_SWITCH_GAP_MS) return;
  const answers = freshAnswers(controller);
  let state = await answers.next(FRESH_ANSWER_MS);
  if (state === 'checking') state = await answers.next(FRESH_DECISION_MS);
  if (state === 'updating') {
    if (root) showStatusText(root, 'loader-updating');
    state = await answers.next(FRESH_INSTALL_MS);
  }
  if (state !== 'ready') {
    if (state === 'failed') console.warn('the newer release did not install; starting the cached one');
    if (state === null) {
      // The worker must not ask a newer release to take over this page once it runs the cached one.
      answers.cancel();
      console.warn('the release check did not answer in time; starting the cached release');
    }
    if (root) clearStatusText(root);
    return;
  }
  sessionValue(KEY_FRESH_SWITCH, String(Date.now()));
  const tookOver =
    workers.controller !== controller ||
    (await Promise.race([
      new Promise((resolve) => workers.addEventListener('controllerchange', () => resolve(true), { once: true })),
      delay(FRESH_TAKEOVER_MS).then(() => false),
    ]));
  if (!tookOver) {
    console.warn('the newer release did not take over in time; starting the cached one');
    if (root) clearStatusText(root);
    return;
  }
  location.reload();
  await new Promise(() => {});
}

// The worker's answers to one `fresh_check`, one at a time; null when none came in time. `cancel`
// tells the worker that this page stopped waiting.
function freshAnswers(controller) {
  const channel = new MessageChannel();
  const queue = [];
  let waiting = null;
  channel.port1.onmessage = (event) => {
    const state = event.data && event.data.type === 'fresh' ? event.data.state : null;
    if (waiting) {
      waiting(state);
      waiting = null;
    } else {
      queue.push(state);
    }
  };
  controller.postMessage({ type: 'fresh_check' }, [channel.port2]);
  return {
    next: (ms) =>
      queue.length
        ? Promise.resolve(queue.shift())
        : new Promise((resolve) => {
            waiting = resolve;
            // A wait that ran out takes no later answer: that one stays queued.
            setTimeout(() => {
              if (waiting !== resolve) return;
              waiting = null;
              resolve(null);
            }, ms);
          }),
    cancel: () => channel.port1.postMessage({ type: 'fresh_cancel' }),
  };
}

function showStatusText(root, key) {
  const status = root.querySelector('.tc-loader-status');
  if (!status) return;
  status.textContent = text(key);
  root.classList.add('is-waiting');
}

function clearStatusText(root) {
  const status = root.querySelector('.tc-loader-status');
  if (status) status.textContent = '';
  root.classList.remove('is-waiting');
}

// The app mounted during init and now checks the session; the screen stays until its first view is
// there, saying what it waits for after a while.
function awaitFirstView(root) {
  const status = setTimeout(() => showStatus(root), STATUS_AFTER_MS);
  Promise.race([firstView(), delay(FIRST_VIEW_TIMEOUT_MS)]).then(() => {
    clearTimeout(status);
    handOver(root);
  });
}

function firstView() {
  if (document.documentElement.hasAttribute(FIRST_VIEW_ATTRIBUTE)) return Promise.resolve();
  return new Promise((resolve) => addEventListener(FIRST_VIEW_EVENT, () => resolve(), { once: true }));
}

function showStatus(root) {
  if (root.classList.contains('has-failed')) return;
  showStatusText(root, 'loader-checking');
}

// The first view is there. Once the mark has assembled and the view has laid out, the mark flies
// onto the sign-in card's mark or departs into the app, or the screen just fades with reduced
// motion. Whatever happens on the way (a hidden tab that draws no frames, an error), the screen is
// gone by the deadline, which starts before anything is awaited.
function handOver(root) {
  Promise.race([animateHandOver(root), delay(HANDOVER_TIMEOUT_MS)])
    .catch((error) => console.error('the loading screen could not hand over', error))
    .finally(() => removeScreen(root));
}

// Hidden first, removed two frames later. The mark holds its last frame (`fill: forwards`); removing
// the screen drops the layer and its animations in one commit, and WebKit can present one frame of
// the un-animated mark (centred, opaque) before the layer goes.
function removeScreen(root) {
  root.classList.add('is-gone');
  Promise.race([nextFrame().then(nextFrame), delay(REMOVE_FALLBACK_MS)]).then(() => root.remove());
}

async function animateHandOver(root) {
  const mark = root.querySelector('.tc-loader-mark');
  if (!mark || !mark.animate || prefersReducedMotion()) {
    await nextFrame();
    root.classList.add('is-done');
    await delay(FADE_MS + 50);
    return;
  }
  await Promise.all([assembled(mark), brandImages()]);
  await nextFrame();
  const target = markTarget();
  root.classList.add('is-handing-over');
  root.setAttribute('aria-busy', 'false');
  const animation = target ? flyInto(mark, target) : depart(mark);
  await Promise.all([animation.finished, delay(BACKDROP_FADE_MS)]);
}

// The mark moves onto the card's mark and scales to its size; the card's mark, hidden meanwhile,
// swaps in for the last frames. Returns the movement, which ends last.
function flyInto(mark, target) {
  const from = mark.getBoundingClientRect();
  const to = target.getBoundingClientRect();
  const scale = Math.min(to.width, to.height) / from.width;
  const dx = to.left + to.width / 2 - (from.left + from.width / 2);
  const dy = to.top + to.height / 2 - (from.top + from.height / 2);
  const timing = { duration: FLIGHT_MS, fill: 'forwards' };
  revealBrandTile(target);
  target.animate([{ opacity: 0 }, { opacity: 0, offset: CROSSFADE_AT }, { opacity: 1 }], { duration: FLIGHT_MS });
  mark.animate([{ opacity: 1 }, { opacity: 1, offset: CROSSFADE_AT }, { opacity: 0 }], timing);
  return mark.animate(
    [{ transform: 'none' }, { transform: `translate(${dx}px, ${dy}px) scale(${scale})` }],
    { ...timing, easing: FLIGHT_EASING },
  );
}

function revealBrandTile(target) {
  const tile = target.closest('.auth-brand')?.querySelector(BRAND_TILE);
  tile?.animate(
    [
      { transform: 'translateX(-70%) scale(0.85)', opacity: 0 },
      { transform: 'none', opacity: 1 },
    ],
    { duration: BRAND_TILE_MS, delay: FLIGHT_MS * CROSSFADE_AT, easing: EMPHASIZED_EASING, fill: 'backwards' },
  );
}

function depart(mark) {
  return mark.animate(
    [
      { transform: 'none', opacity: 1, filter: 'blur(0px)' },
      { transform: 'scale(1.15)', opacity: 0, filter: DEPART_BLUR },
    ],
    { duration: DEPART_MS, easing: EMPHASIZED_EASING, fill: 'forwards' },
  );
}

// The mark's entrance (its finite animations) has played; the typing loops go on.
function assembled(mark) {
  const entrance = (mark.getAnimations ? mark.getAnimations({ subtree: true }) : [])
    .filter((animation) => animation.effect && animation.effect.getTiming().iterations !== Infinity)
    .map((animation) => animation.finished.catch(() => {}));
  return Promise.race([Promise.all(entrance), delay(MAX_ASSEMBLY_WAIT_MS)]);
}

// The sign-in card's brand images (the brand's tile and logo) have loaded or failed, or the wait is
// over.
function brandImages() {
  const images = [...document.querySelectorAll(`${CARD_BRAND} img`)].filter((image) => !image.complete);
  const loaded = images.map((image) => image.decode().catch(() => {}));
  return Promise.race([Promise.all(loaded), delay(MAX_IMAGE_WAIT_MS)]);
}

// The sign-in card's TeamCraft mark, when it is laid out and on screen.
function markTarget() {
  const element = document.querySelector(MARK_TARGET);
  if (!element) return null;
  const rect = element.getBoundingClientRect();
  const isOnScreen = rect.bottom > 0 && rect.right > 0 && rect.top < innerHeight && rect.left < innerWidth;
  return rect.width > 0 && rect.height > 0 && isOnScreen ? element : null;
}

function prefersReducedMotion() {
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

function nextFrame() {
  return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function resumeIfLeft(root) {
  const leftAt = Number(sessionValue(KEY_LEFT_AT, null));
  if (leftAt && Date.now() - leftAt < RESUME_WINDOW_MS) root.classList.add('is-resumed');
  sessionValue(KEY_LEFT_AT, '');
  // A page kept in the back/forward cache comes back as it was, not as a new load.
  addEventListener('pagehide', (event) => {
    if (root.isConnected && !event.persisted) sessionValue(KEY_LEFT_AT, String(Date.now()));
  });
  addEventListener('pageshow', (event) => {
    if (event.persisted) sessionValue(KEY_LEFT_AT, '');
  });
}

// Reads the session storage key, then sets it to `value` (empty: removes it) unless `value` is null.
function sessionValue(key, value) {
  try {
    const previous = sessionStorage.getItem(key);
    if (value === '') sessionStorage.removeItem(key);
    else if (value !== null) sessionStorage.setItem(key, value);
    return previous;
  } catch (error) {
    // Storage blocked: every load assembles the mark.
    return null;
  }
}

function showFailure(root) {
  root.classList.add('has-failed');
  root.removeAttribute('aria-label');
  const panel = root.querySelector('.tc-loader-error');
  if (!panel) return;
  panel.querySelector('.tc-loader-error-title').textContent = text('loader-failed-title');
  panel.querySelector('.tc-loader-error-body').textContent = text('loader-failed-body');
  const retry = panel.querySelector('.tc-loader-retry');
  retry.textContent = text('loader-retry');
  retry.addEventListener('click', () => location.reload());
  panel.hidden = false;
  retry.focus();
}

// The theme the user picked in the app, so a forced light or dark theme does not flash.
function applyTheme() {
  const theme = stored(KEY_THEME);
  if (theme === 'light' || theme === 'dark') document.documentElement.setAttribute('data-theme', theme);
}

// The brand's name as the page title: the copy the app cached on the last visit, else (first visit to
// this server) the server's answer, which the app asks for again right after from the HTTP cache. The
// screen itself always shows the TeamCraft mark; the brand takes over in the handover.
function applyBrandName() {
  const serverUrl = (stored(KEY_SERVER_URL) || '').replace(/\/+$/, '');
  let cached = null;
  try {
    cached = JSON.parse(stored(BRAND_CACHE_PREFIX + serverUrl) || 'null');
  } catch (error) {
    // An unreadable cache is the app's to replace; the screen just asks the server.
  }
  if (cached) {
    showBrandName(cached);
  } else if (serverUrl === '') {
    fetch(BRAND_PATH, { credentials: 'omit' })
      .then((response) => (response.ok ? response.json() : null))
      .then((brand) => brand && showBrandName(brand))
      .catch(() => {});
  }
}

// Only what the app itself accepts: a plain name of bounded length.
function showBrandName(brand) {
  if (!brand || typeof brand !== 'object') return;
  const name = typeof brand.display_name === 'string' ? brand.display_name.trim() : '';
  if (name && [...name].length <= MAX_NAME_CHARS) {
    // As the app does (BrandView::page_title): the product name stays in the tab.
    document.title = name === 'TeamCraft' ? name : `${name} – TeamCraft`;
  }
}

// The app's language setting if it has one, else the browser's languages, else English.
function text(key) {
  const texts = globalThis.teamcraftLoaderTexts || {};
  const languages = [stored(KEY_LOCALE), ...(navigator.languages || [navigator.language])];
  for (const tag of languages) {
    if (!tag) continue;
    const language = texts[tag] || texts[String(tag).split(/[-_]/)[0].toLowerCase()];
    if (language && language[key]) return language[key];
  }
  return (texts.en && texts.en[key]) || '';
}

function stored(key) {
  try {
    return localStorage.getItem(key);
  } catch (error) {
    // Storage blocked (privacy settings): the screen just shows its defaults.
    return null;
  }
}
