/* Runs in Kalshi's own page context (MAIN world).
   At each close Kalshi's page switches itself to the next BTC 15m event with
   history.pushState(null, "", nextEventUrl) and, if that throws, falls back to
   window.location.assign(nextEventUrl) (observed in Kalshi's code and live on
   2026-11-18). While the toolbar sets <html data-ksd-hold> (Follow off, or
   unsent order input), that automatic switch is refused and the fallback page
   load is cancelled; the toolbar then shows "Next market". Switches that follow
   a click or tap on the page, and Next.js's own navigations, pass through. */
(() => {
  'use strict';
  if (window.__ksdHold) return;
  window.__ksdHold = true;
  const EVENT = /^\/markets\/kxbtc15m\/[a-z0-9-]+\/(kxbtc15m-[a-z0-9]+)\/?$/i;
  // A click on a link or button outside the order ticket and the toolbar counts
  // as the user's own navigation for 3 s; clicks into the ticket do not.
  const NAVIGATION = 'a,button,[role=button],[role=tab],[role=option],[role=menuitem],[role=link]';
  const NOT_NAVIGATION = '[data-ksd-ticket],#ksd-window-controls';
  let lastPointer = -Infinity;
  addEventListener('pointerdown', event => {
    const target = event.target;
    if (event.isTrusted && target && typeof target.closest === 'function' &&
        target.closest(NAVIGATION) && !target.closest(NOT_NAVIGATION)) lastPointer = performance.now();
  }, true);

  function eventOf(url) {
    try {
      const u = new URL(url, location.href);
      const m = u.origin === location.origin && u.pathname.match(EVENT);
      return m ? m[1].toLowerCase() : null;
    } catch (_) {
      return null;
    }
  }
  function heldSwitch(url) {
    if (!document.documentElement.hasAttribute('data-ksd-hold')) return false;
    if (performance.now() - lastPointer < 3000) return false;
    const from = eventOf(location.href);
    const to = eventOf(url);
    return !!(from && to && from !== to);
  }
  function report(url) {
    document.dispatchEvent(new CustomEvent('ksd-held', {detail: new URL(url, location.href).href}));
  }

  // Kept outermost: page scripts (Next.js, analytics) wrap pushState after load,
  // so the guard re-wraps whatever function is current.
  let guard = null;
  function wrap() {
    if (history.pushState === guard) return;
    const inner = history.pushState;
    guard = function pushState(state, title, url) {
      if (state == null && url != null && heldSwitch(url)) {
        report(url);
        throw new DOMException('Kalshi Trading window: Follow is holding this market', 'SecurityError');
      }
      return inner.apply(this, arguments);
    };
    history.pushState = guard;
  }
  wrap();
  setInterval(wrap, 500);

  if (window.navigation) {
    navigation.addEventListener('navigate', event => {
      if (!event.cancelable || event.userInitiated || event.hashChange || event.navigationType !== 'push') return;
      if (event.canIntercept && event.destination.sameDocument) return; // handled by the pushState guard
      if (heldSwitch(event.destination.url)) {
        event.preventDefault();
        report(event.destination.url);
      }
    });
  }
})();
