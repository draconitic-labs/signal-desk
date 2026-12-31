'use strict';
(() => {
  const target = decodeURIComponent(location.hash.slice(1));
  let host = '';
  try { host = new URL(target).hostname; } catch (_) { host = ''; }
  document.getElementById('host').textContent = host || target || 'Unknown address';
  document.getElementById('url').textContent = target;
  const note = document.getElementById('note');
  document.getElementById('back').addEventListener('click', () => {
    location.replace(globalThis.KalshiPolicy.SERIES_URL);
  });
  document.getElementById('copy').addEventListener('click', async () => {
    try { await navigator.clipboard.writeText(target); note.textContent = 'Copied'; } catch (_) { note.textContent = 'Copy unavailable'; }
  });
  const allow = document.getElementById('allow');
  allow.hidden = !/^https?:$/.test((() => { try { return new URL(target).protocol; } catch (_) { return ''; } })());
  allow.addEventListener('click', async () => {
    const result = await chrome.runtime.sendMessage({action: 'allow-host', host}).catch(() => null);
    if (result?.ok) location.replace(target); else note.textContent = 'Could not allow ' + host;
  });
})();
