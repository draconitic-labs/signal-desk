/* Runs at document_start, before Kalshi's own theme script reads its
   'kalshi-color-palette' key (values seen in Kalshi's page: light, dark,
   system, accessible-dark, accessible-system). The window uses Kalshi's own
   dark palette; the accessible variant is kept. content.css then takes the
   dark page surfaces to true black. */
'use strict';
try {
  const KEY = 'kalshi-color-palette';
  const current = localStorage.getItem(KEY) || '';
  const wanted = current.startsWith('accessible') ? 'accessible-dark' : 'dark';
  if (current !== wanted) localStorage.setItem(KEY, wanted);
} catch (_) { /* storage unavailable: Chromium's --force-dark-mode still selects Kalshi's dark palette */ }
