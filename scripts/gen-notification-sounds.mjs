#!/usr/bin/env node
// Generates Chimaera's notification sounds into web-ui/public/sounds/:
//   chimaera-finished.wav  — a turn finished (the tone, a major third joins)
//   chimaera-needs-you.wav — an agent waits on you (an octave joins)
//   chimaera-message.wav   — an agent sent you a message (a fifth joins)
// The daemon serves them to browser tabs; the native app bundles the same
// files (tauri.conf.json `bundle.resources`) for its OS notifications.
//
// Deliberately soft: a low tone (351 Hz) that fades in over ~50 ms instead of
// clicking, filtered above ~2 kHz, peaking at -16 dBFS, in a small stereo
// room. The macOS default it replaces (Rebound) peaks near full scale with a
// sub-millisecond attack.
//
// Deterministic (seeded noise, no clock), so re-running reproduces the
// committed files. Usage: node scripts/gen-notification-sounds.mjs

import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

function rng(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function biquad(x, rate, type, f, q) {
  const w = (2 * Math.PI * f) / rate, cw = Math.cos(w), al = Math.sin(w) / (2 * q);
  let b0, b1, b2;
  if (type === "lp") { b0 = (1 - cw) / 2; b1 = 1 - cw; b2 = b0; }
  else if (type === "hp") { b0 = (1 + cw) / 2; b1 = -(1 + cw); b2 = b0; }
  else { b0 = al; b1 = 0; b2 = -al; }
  const a0 = 1 + al, a1 = -2 * cw, a2 = 1 - al;
  let x1 = 0, x2 = 0, y1 = 0, y2 = 0;
  for (let i = 0; i < x.length; i++) {
    const y = (b0 * x[i] + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
    x2 = x1; x1 = x[i]; y2 = y1; y1 = y; x[i] = y;
  }
}

// In-place iterative radix-2 FFT on separate re/im arrays.
function fft(re, im, inverse) {
  const n = re.length;
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) { [re[i], re[j]] = [re[j], re[i]]; [im[i], im[j]] = [im[j], im[i]]; }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const ang = ((inverse ? 2 : -2) * Math.PI) / len, wr = Math.cos(ang), wi = Math.sin(ang);
    for (let i = 0; i < n; i += len) {
      let cr = 1, ci = 0;
      for (let k = 0; k < len / 2; k++) {
        const a = i + k, b = a + len / 2;
        const tr = re[b] * cr - im[b] * ci, ti = re[b] * ci + im[b] * cr;
        re[b] = re[a] - tr; im[b] = im[a] - ti; re[a] += tr; im[a] += ti;
        const ncr = cr * wr - ci * wi; ci = cr * wi + ci * wr; cr = ncr;
      }
    }
  }
  if (inverse) for (let i = 0; i < n; i++) { re[i] /= n; im[i] /= n; }
}

function convolve(x, h) {
  const len = x.length + h.length - 1;
  let n = 1; while (n < len) n <<= 1;
  const ar = new Float64Array(n), ai = new Float64Array(n), br = new Float64Array(n), bi = new Float64Array(n);
  ar.set(x); br.set(h);
  fft(ar, ai, false); fft(br, bi, false);
  for (let i = 0; i < n; i++) {
    const r = ar[i] * br[i] - ai[i] * bi[i], m = ar[i] * bi[i] + ai[i] * br[i];
    ar[i] = r; ai[i] = m;
  }
  fft(ar, ai, true);
  return Float32Array.from(ar.subarray(0, len));
}

// A small, soft room: ~0.75 s RT60, highs dying faster than lows.
function impulse(rate, seed) {
  const n = Math.round(1.1 * rate);
  const out = [new Float32Array(n), new Float32Array(n)];
  const pre = Math.round(0.009 * rate);
  [0, 1].forEach((ch) => {
    const r = rng(seed + ch * 101);
    // Early reflections: sparse taps 5–45 ms, each side its own pattern.
    for (let k = 0; k < 10; k++) {
      const t = 0.005 + r() * 0.04;
      out[ch][Math.round(t * rate)] += (r() < 0.5 ? -1 : 1) * 0.5 * Math.exp(-t / 0.03);
    }
    // Late tail: two noise bands with different decay = frequency damping.
    const lo = new Float32Array(n), hi = new Float32Array(n);
    for (let i = pre; i < n; i++) {
      const t = (i - pre) / rate;
      const fadeIn = Math.min(1, t / 0.02);
      lo[i] = (r() * 2 - 1) * fadeIn * Math.exp((-6.9 * t) / 0.75);
      hi[i] = (r() * 2 - 1) * fadeIn * Math.exp((-6.9 * t) / 0.3);
    }
    biquad(lo, rate, "lp", 1800, 0.707);
    biquad(hi, rate, "hp", 1800, 0.707);
    for (let i = 0; i < n; i++) out[ch][i] += 0.35 * lo[i] + 0.12 * hi[i];
  });
  // Equal energy per channel.
  for (const ch of out) {
    let e = 0; for (const v of ch) e += v * v;
    const g = 1 / Math.sqrt(e); for (let i = 0; i < n; i++) ch[i] *= g;
  }
  return out;
}

// Tuner settings → partials. Matches the widget's tuner, plus a faint
// harmonic body that makes a sine read as an instrument, not a test tone.
function fromTuner(P) {
  const f = P.pitch, a = P.attack / 1000, tau = P.length / 1000, parts = [];
  const from = P.slide ? f * Math.pow(2, -P.slide / 1200) : 0;
  parts.push({ f, from, glide: 0.03, amp: 1, a, tau });
  parts.push({ f: 2 * f, from: from && 2 * from, glide: 0.03, amp: 0.035 + (P.overtones || 0) / 100, a, tau: tau * 0.6, body: true });
  parts.push({ f: 3 * f, amp: 0.012 + (P.overtones || 0) / 200, a, tau: tau * 0.4, body: true });
  const ratio = [0, 1.26, 1.335, 1.498, 2][P.interval];
  if (ratio && P.voice) {
    parts.push({ f: f * ratio, from: from && from * ratio, glide: 0.03, amp: P.voice / 100, a: a + 0.015, tau: tau * 0.9, at: P.delay / 1000 });
  }

  return { lp: P.warmth, room: P.room / 100, parts };
}

// Ensemble: center voice plus a voice either side, ±det cents, panned.
const ENSEMBLE = [
  { det: 0, l: 0.72, r: 0.72 },
  { det: -3.5, l: 0.32, r: 0.12 },
  { det: 3.5, l: 0.12, r: 0.32 },
];

function render(spec, rate, peakDb) {
  const end = Math.max(...spec.parts.map((p) => (p.at || 0) + p.a + p.tau * 9.2));
  const n = Math.ceil((end + 0.02) * rate);
  const dry = [new Float32Array(n), new Float32Array(n)];
  const r = rng(77);
  spec.parts.forEach((p, k) => {
    const start = Math.round((p.at || 0) * rate);
    const voices = p.noise ? [{ det: 0, l: 0.6, r: 0.6 }] : ENSEMBLE;
    voices.forEach((v, vi) => {
      const buf = new Float32Array(n);
      const nr = rng(1234 + k * 7 + vi);
      let phase = r() * 2 * Math.PI;
      const det = Math.pow(2, v.det / 1200);
      for (let i = start; i < n; i++) {
        const t = (i - start) / rate;
        const env = t < p.a ? Math.sin((Math.PI / 2) * (t / p.a)) ** 2 : Math.exp(-(t - p.a) / p.tau);
        let s;
        if (p.noise) s = nr() * 2 - 1;
        else {
          const f = (p.from ? p.f + (p.from - p.f) * Math.exp(-t / p.glide) : p.f) * det;
          phase += (2 * Math.PI * f) / rate;
          s = Math.sin(phase);
        }
        buf[i] = env * s;
      }
      if (p.bp) biquad(buf, rate, "bp", p.bp, p.q);
      let pk = 1;
      if (p.noise) { pk = 0; for (const x of buf) pk = Math.max(pk, Math.abs(x)); }
      for (let i = 0; i < n; i++) {
        dry[0][i] += (p.amp * v.l * buf[i]) / pk;
        dry[1][i] += (p.amp * v.r * buf[i]) / pk;
      }
    });
  });
  for (const ch of dry) {
    biquad(ch, rate, "hp", 120, 0.707); // nothing below what speakers carry
    if (spec.lp) { biquad(ch, rate, "lp", spec.lp, 0.707); biquad(ch, rate, "lp", spec.lp, 0.707); }
  }
  const ir = impulse(rate, 9);
  const mix = spec.room;
  const out = dry.map((ch, c) => {
    const wet = convolve(ch, ir[c]);
    const o = new Float32Array(wet.length);
    for (let i = 0; i < o.length; i++) o[i] = (i < ch.length ? ch[i] * (1 - mix * 0.5) : 0) + wet[i] * mix * 0.9;
    return o;
  });
  // Trim the tail once it is inaudible (-70 dB under the peak), fade out.
  let peak = 0;
  for (const ch of out) for (const v of ch) peak = Math.max(peak, Math.abs(v));
  let last = 0;
  const floor = peak * Math.pow(10, -70 / 20);
  for (const ch of out) for (let i = ch.length - 1; i > last; i--) if (Math.abs(ch[i]) > floor) { last = i; break; }
  const len = Math.min(out[0].length, last + Math.round(0.02 * rate));
  const g = Math.pow(10, peakDb / 20) / peak;
  const fade = Math.round(0.06 * rate);
  return out.map((ch) => {
    const o = ch.slice(0, len);
    for (let i = 0; i < len; i++) o[i] *= g * (i >= len - fade ? (len - i) / fade : 1);
    return o;
  });
}

// 16-bit stereo WAV with TPDF dither so quiet reverb tails stay smooth.
function wav(chs, rate) {
  const n = chs[0].length, buf = Buffer.alloc(44 + n * 4), d = rng(5);
  buf.write("RIFF", 0); buf.writeUInt32LE(36 + n * 4, 4); buf.write("WAVE", 8);
  buf.write("fmt ", 12); buf.writeUInt32LE(16, 16); buf.writeUInt16LE(1, 20); buf.writeUInt16LE(2, 22);
  buf.writeUInt32LE(rate, 24); buf.writeUInt32LE(rate * 4, 28); buf.writeUInt16LE(4, 32); buf.writeUInt16LE(16, 34);
  buf.write("data", 36); buf.writeUInt32LE(n * 4, 40);
  for (let i = 0; i < n; i++) for (let c = 0; c < 2; c++) {
    const v = chs[c][i] * 32767 + (d() - d());
    buf.writeInt16LE(Math.max(-32768, Math.min(32767, Math.round(v))), 44 + (i * 2 + c) * 2);
  }
  return buf;
}

// The tuned base (pitch Hz, attack/length/delay ms, room/voice %, slide
// cents, warmth = low-pass Hz; interval: 1 third, 3 fifth, 4 octave).
const BASE = { pitch: 351, attack: 51, length: 130, room: 20, interval: 1, voice: 35, delay: 30, slide: 40, warmth: 2150 };
const SOUNDS = {
  "chimaera-finished": BASE,
  "chimaera-needs-you": { ...BASE, interval: 4, voice: 30 },
  "chimaera-message": { ...BASE, interval: 3, voice: 32 },
};
const RATE = 48000;
const PEAK_DB = -16;

const out = join(dirname(fileURLToPath(import.meta.url)), "..", "web-ui", "public", "sounds");
for (const [name, settings] of Object.entries(SOUNDS)) {
  const file = join(out, `${name}.wav`);
  writeFileSync(file, wav(render(fromTuner(settings), RATE, PEAK_DB), RATE));
  console.log(`wrote ${file}`);
}
