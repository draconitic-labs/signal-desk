/* Contrast table for every colour token in ui/style.css, against the #000 background.
 * Run: node ui/tests/contrast.cjs            prints the table and fails on any token below its role's minimum.
 * Roles come from the token comments: text >= 4.5:1, line (chart data line) >= 3:1, rule = separator (reported only). */
'use strict';
const fs = require('node:fs');
const path = require('node:path');

function parseTokens(css) {
  const root = css.slice(css.indexOf(':root'), css.indexOf('}', css.indexOf(':root')));
  const out = [];
  const re = /(--[\w-]+):\s*(#[0-9A-Fa-f]{6})\s*;\s*\/\*\s*([^*]*?)\s*\*\//g;
  let m;
  while ((m = re.exec(root))) {
    const roles = [];
    for (const part of m[3].split(';')) {
      const [role, ...rest] = part.split(':');
      if (role && role.trim()) roles.push({role: role.trim(), use: rest.join(':').trim()});
    }
    out.push({name: m[1], hex: m[2].toUpperCase(), roles});
  }
  return out;
}
const channel = c => { c /= 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
const rgb = hex => [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16));
const luminance = hex => { const [r, g, b] = rgb(hex).map(channel); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const ratio = (a, b = '#000000') => { const x = luminance(a), y = luminance(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };

/* CIE Lab (D65) and simulated colour-vision deficiency (Machado et al. 2009, severity 1.0). */
const MACHADO = {
  deuteranopia: [[0.367322, 0.860646, -0.227968], [0.280085, 0.672501, 0.047413], [-0.011820, 0.042940, 0.968881]],
  protanopia: [[0.152286, 1.052583, -0.204868], [0.114503, 0.786281, 0.099216], [-0.003882, -0.048116, 1.051998]]
};
function linear(hex) { return rgb(hex).map(channel); }
function lab(lin) {
  const [r, g, b] = lin;
  const X = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047, Y = 0.2126 * r + 0.7152 * g + 0.0722 * b, Z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
  const f = t => (t > 0.008856 ? Math.cbrt(t) : 7.787 * t + 16 / 116);
  return [116 * f(Y) - 16, 500 * (f(X) - f(Y)), 200 * (f(Y) - f(Z))];
}
function simulate(lin, kind) {
  const M = MACHADO[kind];
  return M.map(row => Math.min(1, Math.max(0, row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2])));
}
function deltaE(a, b, kind) {
  let la = linear(a), lb = linear(b);
  if (kind) { la = simulate(la, kind); lb = simulate(lb, kind); }
  const [x, y] = [lab(la), lab(lb)];
  return Math.hypot(x[0] - y[0], x[1] - y[1], x[2] - y[2]);
}

function check(css) {
  const tokens = parseTokens(css);
  const rows = [], failures = [];
  for (const t of tokens) {
    const r = ratio(t.hex);
    for (const {role, use} of t.roles) {
      const min = role === 'text' ? 4.5 : role === 'line' ? 3 : null;
      const pass = min === null ? 'n/a' : r >= min ? 'pass' : 'FAIL';
      if (pass === 'FAIL') failures.push(t.name + ' ' + role + ' ' + r.toFixed(2));
      rows.push({token: t.name, hex: t.hex, role, use, ratio: r, min, pass});
    }
  }
  const byName = Object.fromEntries(tokens.map(t => [t.name, t.hex]));
  // strict: every pair must differ by ΔE76 >= 20 (lines of the same shape on one chart).
  // adjacent: only neighbours in the list are compared (a fixed categorical order, labelled in a legend).
  const groups = {
    'Main chart': {names: ['--fg', '--accent', '--target', '--event'], strict: true},
    'Main chart markers': {names: ['--fg-2', '--mark', '--event'], strict: false},
    'YES chart': {names: ['--up', '--down', '--fg-2'], strict: true},
    'Candles': {names: ['--up', '--down', '--target', '--fg'], strict: true},
    'Venue lines': {names: ['--venue-1', '--venue-2', '--venue-3', '--venue-4', '--venue-5', '--venue-6', '--venue-7', '--venue-8'], strict: false, adjacent: true}
  };
  const pairs = [];
  for (const [chart, g] of Object.entries(groups)) {
    const names = g.names.filter(n => byName[n]);
    for (let i = 0; i < names.length; i++) for (let j = i + 1; j < names.length; j++) {
      if (g.adjacent && j !== i + 1) continue;
      const a = byName[names[i]], b = byName[names[j]];
      const e = deltaE(a, b), d = deltaE(a, b, 'deuteranopia'), p = deltaE(a, b, 'protanopia');
      pairs.push({chart, a: names[i], b: names[j], normal: e, deuteranopia: d, protanopia: p});
      if (g.strict && e < 20) failures.push('lines not distinct: ' + chart + ' ' + names[i] + '/' + names[j] + ' ΔE ' + e.toFixed(1));
    }
  }
  return {rows, pairs, failures, tokens};
}

function table(result) {
  const lines = ['| Token | Colour | Role | Used for | Ratio vs #000 | Minimum | Result |', '|---|---|---|---|---|---|---|'];
  for (const r of result.rows) lines.push(`| ${r.token} | ${r.hex} | ${r.role} | ${r.use} | ${r.ratio.toFixed(2)}:1 | ${r.min === null ? '—' : r.min + ':1'} | ${r.pass} |`);
  lines.push('', '| Chart | Pair | ΔE76 normal | ΔE76 deuteranopia | ΔE76 protanopia |', '|---|---|---|---|---|');
  for (const p of result.pairs) lines.push(`| ${p.chart} | ${p.a} / ${p.b} | ${p.normal.toFixed(1)} | ${p.deuteranopia.toFixed(1)} | ${p.protanopia.toFixed(1)} |`);
  return lines.join('\n');
}

module.exports = {parseTokens, ratio, deltaE, check, table};
if (require.main === module) {
  const css = fs.readFileSync(path.join(__dirname, '..', 'style.css'), 'utf8');
  const result = check(css);
  console.log(table(result));
  if (result.failures.length) { console.error('FAIL ' + result.failures.join('; ')); process.exit(1); }
  console.log('\nPASS contrast: ' + result.rows.length + ' token roles, ' + result.pairs.length + ' line pairs');
}
