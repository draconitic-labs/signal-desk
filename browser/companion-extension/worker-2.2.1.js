/* Chromium keeps running the previously registered service worker of an
   extension loaded with --load-extension when only the files change, even
   across a version change (observed 2026-11-19: 1.0.0's worker kept running
   under 2.1.0). A worker file named for the version makes Chromium register
   the new one. The version and this file name change together
   (scripts/test_companion.py checks it). */
importScripts('background.js');
