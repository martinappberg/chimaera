#!/usr/bin/env node
// Generates the Windows-only brand assets under icons/windows/:
//
//   icon.ico               the app/exe/taskbar/tray/installer icon
//   installer-header.bmp   NSIS MUI2 header (150x57)
//   installer-sidebar.bmp  NSIS MUI2 welcome/finish sidebar (164x314)
//
// The mark is the same geometry as web-ui/src/lib/shared/BrandMark.svelte and
// web-ui/public/favicon.svg (a hexagon shell around a "C", 240-unit grid). The
// macOS tile in icons/icon.png reads as a small grey glyph in a white box on a
// Windows taskbar, so the Windows icon drops the tile: the mark fills the frame,
// its hexagon filled in charcoal with the dark-theme silver ramp on top, which
// holds on a light and a dark taskbar alike. 16-32 px are tuned to whole pixels
// with a smaller "C" so the shell and the C don't merge into one grey blot, and
// 16-24 px use one flat silver.
//
// Rendering goes through headless Edge (or Chrome) so the wordmark is set in the
// system UI font the app itself uses; nothing is downloaded. Regenerate on
// Windows 11 or Server 2025, whose Segoe UI Variable the committed bitmaps use:
// elsewhere the wordmark falls back to another face. Each icon is drawn on
// black and on white and the alpha recovered from the pair, which doesn't
// depend on the browser keeping a transparent screenshot background.
//
//   node scripts/gen-windows-assets.mjs [--preview <dir>]
//
// --preview also writes PNGs of every asset plus a strip of the icon sizes on
// light and dark grounds, for review. Set CHIMAERA_BROWSER to pick the browser.

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { deflateSync, inflateSync } from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
const outDir = join(here, "..", "icons", "windows");

// --- the mark ---------------------------------------------------------------

const HEX = "120,46 186,84 186,156 120,194 54,156 54,84";
// The light-theme ramp (BrandMark on a light surface) and the dark-theme ramp.
const RAMP_LIGHT = ["#2c2c30", "#5c5c62", "#9a9aa0"];
const RAMP_DARK = ["#7c7c82", "#b4b4ba", "#f2f2f5"];
// The icon's hexagon interior: the dark theme's ground, a touch lighter at the
// top so the large sizes don't read as a flat hole.
const CHARCOAL = ["#303036", "#1f1f24"];

/** The "C": a 264-degree arc open on the right, ends at +-48 degrees. */
function cPath(r) {
  const dx = r * Math.cos((48 * Math.PI) / 180);
  const dy = r * Math.sin((48 * Math.PI) / 180);
  const f = (n) => n.toFixed(2);
  return `M${f(120 + dx)} ${f(120 + dy)} A ${r} ${r} 0 1 1 ${f(120 + dx)} ${f(120 - dy)}`;
}

let gradientSeq = 0;

/**
 * The mark as an SVG. `vb` is the square viewBox edge around the grid centre
 * (smaller = the mark fills more of the frame); the strokes take either a
 * `ramp` or one `flat` colour; `fill` (a top/bottom pair) fills the hexagon.
 */
function markSvg({ px, vb = 240, width = 15, r = 47, ramp, flat, fill }) {
  const o = (240 - vb) / 2;
  const id = `g${++gradientSeq}`;
  let defs = "";
  if (!flat) {
    defs +=
      `<linearGradient id="${id}s" gradientUnits="userSpaceOnUse" x1="54" y1="84" x2="186" y2="156">` +
      `<stop offset="0" stop-color="${ramp[0]}"/><stop offset="0.5" stop-color="${ramp[1]}"/>` +
      `<stop offset="1" stop-color="${ramp[2]}"/></linearGradient>`;
  }
  if (fill) {
    defs +=
      `<linearGradient id="${id}f" gradientUnits="userSpaceOnUse" x1="0" y1="46" x2="0" y2="194">` +
      `<stop offset="0" stop-color="${fill[0]}"/><stop offset="1" stop-color="${fill[1]}"/></linearGradient>`;
  }
  const stroke = flat ?? `url(#${id}s)`;
  // The fill is stroked as wide as the shell so its round joins sit under the
  // shell's and no fill pokes past an anti-aliased corner.
  const body = fill
    ? `<polygon points="${HEX}" fill="url(#${id}f)" stroke="url(#${id}f)" stroke-width="${width}" stroke-linejoin="round"/>`
    : "";
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}" viewBox="${o} ${o} ${vb} ${vb}">` +
    `<defs>${defs}</defs>${body}` +
    `<g fill="none" stroke="${stroke}" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round">` +
    `<polygon points="${HEX}"/><path d="${cPath(r)}"/></g></svg>`
  );
}

// Per-size tuning. From 40 px up, the brand proportions (15-unit stroke, r 47).
// At 16-32 the numbers are solved per size so the shell is a whole number of
// pixels wide and its vertical sides, and the C's left edge, land on pixel
// boundaries: scale s = px / vb, stroke = width * s px, and the shell's outer
// left edge sits at px/2 - (66 + width/2) * s. The C shrinks to keep about a
// pixel of fill between it and the shell, and 16-24 drop the ramp for one flat
// silver, which a 2 px stroke can't show anyway.
const SMALL = "#d4d4da";
const ICON_SIZES = [
  { px: 16, vb: 176, width: 22, r: 33, flat: SMALL }, // 2 px stroke, edge at x=1
  { px: 20, vb: 165, width: 16.5, r: 41.25, flat: SMALL }, // 2 px, x=1
  { px: 24, vb: 176, width: 14.67, r: 44, flat: SMALL }, // 2 px, x=2
  { px: 32, vb: 168.96, width: 15.84, r: 43, ramp: RAMP_DARK }, // 3 px, x=2
  { px: 40, vb: 176, width: 15, r: 47, ramp: RAMP_DARK },
  { px: 48, vb: 176, width: 15, r: 47, ramp: RAMP_DARK },
  { px: 64, vb: 174, width: 15, r: 47, ramp: RAMP_DARK },
  { px: 96, vb: 174, width: 15, r: 47, ramp: RAMP_DARK },
  { px: 256, vb: 174, width: 15, r: 47, ramp: RAMP_DARK },
];

// Single quotes: this lands inside a double-quoted style attribute.
const FONT = `'Segoe UI Variable Display', 'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif`;
// The app's own wordmark styling (HomeNavigation's .brand > span).
const wordmark = (size, color) =>
  `<span style="font: 550 ${size}px ${FONT}; letter-spacing: -0.035em; color: ${color}; line-height: 1">chimaera</span>`;

// An NSIS MUI2 window's welcome page and header band are the system window
// colour (white) and its other pages a light grey: the sidebar is the app's
// light rail beside that white, the header bitmap white so it melts into its band.
const RAIL = "#f3f3f5";
const EDGE = "#e3e3e7";
const INK = "#1d1d20";

const SIDEBAR = { w: 164, h: 314 };
const HEADER = { w: 150, h: 57 };

function sidebarHtml() {
  return (
    `<div style="position:absolute;inset:0;background:${RAIL};box-shadow:inset -1px 0 0 ${EDGE}">` +
    `<div style="position:absolute;left:0;right:1px;top:72px;display:flex;flex-direction:column;align-items:center;gap:12px">` +
    markSvg({ px: 84, ramp: RAMP_LIGHT }) +
    wordmark(25, INK) +
    `</div></div>`
  );
}

// Right-aligned: installer-hooks.nsh puts the bitmap at the header's right end
// (MUI_HEADERIMAGE_RIGHT), and the page title runs on the left.
function headerHtml() {
  return (
    `<div style="position:absolute;inset:0;background:#ffffff;display:flex;align-items:center;justify-content:flex-end;gap:7px;padding-right:12px">` +
    markSvg({ px: 26, ramp: RAMP_LIGHT }) +
    wordmark(17, INK) +
    `</div>`
  );
}

// --- layout + render ----------------------------------------------------------

const PAGE_W = 1000;
const ICON_Y = 360; // icons on black at ICON_Y, on white at ICON_Y + 300
const iconX = [];
{
  let x = 0;
  for (const s of ICON_SIZES) {
    iconX.push(x);
    x += s.px + 8;
  }
}
const PAGE_H = ICON_Y + 600;

function pageHtml() {
  const box = (x, y, w, h, inner, bg = "transparent") =>
    `<div style="position:absolute;left:${x}px;top:${y}px;width:${w}px;height:${h}px;overflow:hidden;background:${bg}">${inner}</div>`;
  let body = box(0, 0, SIDEBAR.w, SIDEBAR.h, sidebarHtml());
  body += box(200, 0, HEADER.w, HEADER.h, headerHtml());
  ICON_SIZES.forEach((s, i) => {
    const svg = markSvg({ ...s, fill: CHARCOAL });
    body += box(iconX[i], ICON_Y, s.px, s.px, svg, "#000000");
    body += box(iconX[i], ICON_Y + 300, s.px, s.px, svg, "#ffffff");
  });
  return `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;background:#808080}svg{display:block}</style></head><body>${body}</body></html>`;
}

function findBrowser() {
  const candidates = [
    process.env.CHIMAERA_BROWSER,
    "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
    "C:/Program Files/Google/Chrome/Application/chrome.exe",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  ].filter(Boolean);
  const found = candidates.find((p) => existsSync(p));
  if (!found) throw new Error("no Edge/Chrome found; set CHIMAERA_BROWSER to its executable");
  return found;
}

function screenshot() {
  const work = mkdtempSync(join(tmpdir(), "chimaera-winassets-"));
  try {
    const page = join(work, "page.html");
    const shot = join(work, "shot.png");
    writeFileSync(page, pageHtml());
    execFileSync(
      findBrowser(),
      [
        "--headless",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        `--user-data-dir=${join(work, "profile")}`,
        "--force-device-scale-factor=1",
        "--hide-scrollbars",
        `--window-size=${PAGE_W},${PAGE_H}`,
        `--screenshot=${shot}`,
        pathToFileURL(page).href,
      ],
      { stdio: "ignore", timeout: 60_000 },
    );
    return decodePng(readFileSync(shot));
  } finally {
    rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

// --- PNG in/out ---------------------------------------------------------------

function decodePng(buf) {
  let o = 8;
  let w = 0, h = 0, ct = 0;
  const idat = [];
  while (o < buf.length) {
    const len = buf.readUInt32BE(o);
    const type = buf.toString("ascii", o + 4, o + 8);
    const data = buf.subarray(o + 8, o + 8 + len);
    if (type === "IHDR") {
      w = data.readUInt32BE(0);
      h = data.readUInt32BE(4);
      ct = data[9];
      if (data[8] !== 8 || data[12] !== 0 || (ct !== 6 && ct !== 2)) {
        throw new Error("screenshot is not 8-bit non-interlaced RGB(A)");
      }
    } else if (type === "IDAT") idat.push(data);
    o += 12 + len;
  }
  const bpp = ct === 6 ? 4 : 3;
  const raw = inflateSync(Buffer.concat(idat));
  const stride = w * bpp;
  const cur = Buffer.alloc(stride);
  const prev = Buffer.alloc(stride);
  const out = Buffer.alloc(w * h * 4);
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let i = 0; i < stride; i++) {
      const a = i >= bpp ? cur[i - bpp] : 0;
      const b = prev[i];
      const c = i >= bpp ? prev[i - bpp] : 0;
      let v = line[i];
      if (f === 1) v += a;
      else if (f === 2) v += b;
      else if (f === 3) v += (a + b) >> 1;
      else if (f === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      cur[i] = v & 0xff;
    }
    for (let x = 0; x < w; x++) {
      const d = (y * w + x) * 4;
      out[d] = cur[x * bpp];
      out[d + 1] = cur[x * bpp + 1];
      out[d + 2] = cur[x * bpp + 2];
      out[d + 3] = bpp === 4 ? cur[x * bpp + 3] : 255;
    }
    cur.copy(prev);
  }
  return { w, h, px: out };
}

const CRC_TABLE = new Uint32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});

function crc32(buf) {
  let c = 0xffffffff;
  for (const byte of buf) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const out = Buffer.alloc(12 + data.length);
  out.writeUInt32BE(data.length, 0);
  out.write(type, 4, "ascii");
  data.copy(out, 8);
  out.writeUInt32BE(crc32(out.subarray(4, 8 + data.length)), 8 + data.length);
  return out;
}

function encodePng({ w, h, px }) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  const raw = Buffer.alloc(h * (w * 4 + 1));
  for (let y = 0; y < h; y++) px.copy(raw, y * (w * 4 + 1) + 1, y * w * 4, (y + 1) * w * 4);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

// --- images -------------------------------------------------------------------

function crop(img, x0, y0, w, h) {
  const px = Buffer.alloc(w * h * 4);
  for (let y = 0; y < h; y++) {
    img.px.copy(px, y * w * 4, ((y0 + y) * img.w + x0) * 4, ((y0 + y) * img.w + x0 + w) * 4);
  }
  return { w, h, px };
}

/** Straight RGBA from the same pixels composited on black and on white. */
function unmatte(onBlack, onWhite) {
  const { w, h } = onBlack;
  const px = Buffer.alloc(w * h * 4);
  for (let i = 0; i < w * h; i++) {
    const o = i * 4;
    let spread = 0;
    for (let c = 0; c < 3; c++) spread += onWhite.px[o + c] - onBlack.px[o + c];
    const a = Math.max(0, Math.min(255, Math.round(255 - spread / 3)));
    px[o + 3] = a;
    for (let c = 0; c < 3; c++) {
      px[o + c] = a === 0 ? 0 : Math.max(0, Math.min(255, Math.round((onBlack.px[o + c] * 255) / a)));
    }
  }
  return { w, h, px };
}

/** 24-bit uncompressed bottom-up BMP: the format NSIS MUI2 loads. */
function encodeBmp({ w, h, px }) {
  const rowBytes = Math.ceil((w * 3) / 4) * 4;
  const out = Buffer.alloc(54 + rowBytes * h);
  out.write("BM", 0, "ascii");
  out.writeUInt32LE(out.length, 2);
  out.writeUInt32LE(54, 10);
  out.writeUInt32LE(40, 14);
  out.writeInt32LE(w, 18);
  out.writeInt32LE(h, 22);
  out.writeUInt16LE(1, 26);
  out.writeUInt16LE(24, 28);
  out.writeUInt32LE(0, 30); // BI_RGB
  out.writeUInt32LE(rowBytes * h, 34);
  out.writeInt32LE(2835, 38); // 72 dpi
  out.writeInt32LE(2835, 42);
  for (let y = 0; y < h; y++) {
    const row = 54 + (h - 1 - y) * rowBytes;
    for (let x = 0; x < w; x++) {
      const s = (y * w + x) * 4;
      out[row + x * 3] = px[s + 2];
      out[row + x * 3 + 1] = px[s + 1];
      out[row + x * 3 + 2] = px[s];
    }
  }
  return out;
}

/** A classic 32-bit BGRA DIB icon entry (with its AND mask). */
function icoDib({ w, h, px }) {
  const maskRow = Math.ceil(w / 32) * 4;
  const out = Buffer.alloc(40 + w * h * 4 + maskRow * h);
  out.writeUInt32LE(40, 0);
  out.writeInt32LE(w, 4);
  out.writeInt32LE(h * 2, 8); // XOR + AND masks
  out.writeUInt16LE(1, 12);
  out.writeUInt16LE(32, 14);
  out.writeUInt32LE(w * h * 4 + maskRow * h, 20);
  for (let y = 0; y < h; y++) {
    const row = 40 + (h - 1 - y) * w * 4;
    const mask = 40 + w * h * 4 + (h - 1 - y) * maskRow;
    for (let x = 0; x < w; x++) {
      const s = (y * w + x) * 4;
      out[row + x * 4] = px[s + 2];
      out[row + x * 4 + 1] = px[s + 1];
      out[row + x * 4 + 2] = px[s];
      out[row + x * 4 + 3] = px[s + 3];
      if (px[s + 3] === 0) out[mask + (x >> 3)] |= 0x80 >> (x & 7);
    }
  }
  return out;
}

/** An .ico: DIB entries below 256 px (every reader takes them), PNG at 256. */
function encodeIco(images) {
  const blobs = images.map((img) => (img.w >= 256 ? encodePng(img) : icoDib(img)));
  const header = Buffer.alloc(6 + 16 * images.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(images.length, 4);
  let offset = header.length;
  images.forEach((img, i) => {
    const e = 6 + i * 16;
    header[e] = img.w >= 256 ? 0 : img.w;
    header[e + 1] = img.h >= 256 ? 0 : img.h;
    header.writeUInt16LE(1, e + 4);
    header.writeUInt16LE(32, e + 6);
    header.writeUInt32LE(blobs[i].length, e + 8);
    header.writeUInt32LE(offset, e + 12);
    offset += blobs[i].length;
  });
  return Buffer.concat([header, ...blobs]);
}

/** `img` (straight RGBA) composited onto an opaque ground. */
function onGround(img, rgb) {
  const px = Buffer.alloc(img.w * img.h * 4);
  for (let i = 0; i < img.w * img.h; i++) {
    const a = img.px[i * 4 + 3] / 255;
    for (let c = 0; c < 3; c++) px[i * 4 + c] = Math.round(img.px[i * 4 + c] * a + rgb[c] * (1 - a));
    px[i * 4 + 3] = 255;
  }
  return { w: img.w, h: img.h, px };
}

/** Icon sizes side by side, each on the given ground, `pad` px apart. */
function strip(images, rgb, pad = 12) {
  const h = Math.max(...images.map((i) => i.h)) + pad * 2;
  const w = images.reduce((n, i) => n + i.w + pad, pad);
  const px = Buffer.alloc(w * h * 4);
  for (let i = 0; i < w * h; i++) px.set([...rgb, 255], i * 4);
  let x = pad;
  for (const img of images) {
    const flat = onGround(img, rgb);
    const y0 = h - pad - img.h;
    for (let y = 0; y < img.h; y++) flat.px.copy(px, ((y0 + y) * w + x) * 4, y * img.w * 4, (y + 1) * img.w * 4);
    x += img.w + pad;
  }
  return { w, h, px };
}

/** Nearest-neighbour upscale, so a preview shows the real pixels. */
function zoom(img, k) {
  const w = img.w * k;
  const h = img.h * k;
  const px = Buffer.alloc(w * h * 4);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const src = (Math.floor(y / k) * img.w + Math.floor(x / k)) * 4;
      img.px.copy(px, (y * w + x) * 4, src, src + 4);
    }
  }
  return { w, h, px };
}

// --- main ---------------------------------------------------------------------

const previewArg = process.argv.indexOf("--preview");
const previewDir = previewArg > 0 ? process.argv[previewArg + 1] : null;

const shot = screenshot();
const sidebar = crop(shot, 0, 0, SIDEBAR.w, SIDEBAR.h);
const header = crop(shot, 200, 0, HEADER.w, HEADER.h);
const icons = ICON_SIZES.map((s, i) =>
  unmatte(crop(shot, iconX[i], ICON_Y, s.px, s.px), crop(shot, iconX[i], ICON_Y + 300, s.px, s.px)),
);

mkdirSync(outDir, { recursive: true });
writeFileSync(join(outDir, "installer-sidebar.bmp"), encodeBmp(sidebar));
writeFileSync(join(outDir, "installer-header.bmp"), encodeBmp(header));
writeFileSync(join(outDir, "icon.ico"), encodeIco(icons));
console.log(`wrote ${outDir}: icon.ico, installer-header.bmp, installer-sidebar.bmp`);

if (previewDir) {
  mkdirSync(previewDir, { recursive: true });
  writeFileSync(join(previewDir, "installer-sidebar.png"), encodePng(sidebar));
  writeFileSync(join(previewDir, "installer-header.png"), encodePng(header));
  icons.forEach((img) => writeFileSync(join(previewDir, `icon-${img.w}.png`), encodePng(img)));
  const pick = icons.filter((i) => [16, 24, 32, 48, 256].includes(i.w));
  // Windows 11's light and dark taskbar grounds.
  writeFileSync(join(previewDir, "icon-strip-light.png"), encodePng(strip(pick, [0xf3, 0xf3, 0xf3])));
  writeFileSync(join(previewDir, "icon-strip-dark.png"), encodePng(strip(pick, [0x20, 0x20, 0x20])));
  // The hand-tuned small sizes, pixel for pixel at 8x.
  const small = icons.filter((i) => i.w <= 32);
  for (const [name, rgb] of [["light", [0xf3, 0xf3, 0xf3]], ["dark", [0x20, 0x20, 0x20]]]) {
    writeFileSync(join(previewDir, `icon-small-8x-${name}.png`), encodePng(zoom(strip(small, rgb, 4), 8)));
  }
  console.log(`previews in ${previewDir}`);
}
