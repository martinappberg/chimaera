// The endpoint behind the Chimaera app's anonymous active-install count
// (TELEMETRY.md; the sender is crates/chimaera-app/src/telemetry.rs).
//
// It accepts exactly one request shape, POST /v1/active with
//   {"v":"<version>","os":"macos","arch":"aarch64","week":true,"month":false}
// and writes one Analytics Engine data point per accepted request. Nothing
// else is kept.
//
// Privacy: this Worker never reads the client IP address, the request
// headers (no CF-Connecting-IP, User-Agent, cookies), or `request.cf`, and
// it writes no identifier of any kind. The data point holds only the five
// body fields. Counting needs no identifier: the app sends at most one ping
// a day and marks its first ping of a week and of a month, so counting
// requests counts installs.

const MAX_BODY_BYTES = 256;
const KEYS = ["v", "os", "arch", "week", "month"];
const OS = new Set(["macos", "windows", "linux"]);
// A release version: digits and dots, an optional pre-release tag.
const VERSION = /^[0-9]{1,4}(\.[0-9]{1,4}){1,3}(-[0-9A-Za-z.]{1,20})?$/;
// Rust's std::env::consts::ARCH values: short, lowercase, digits, underscores.
const ARCH = /^[a-z0-9_]{1,16}$/;

/** The validated body, or null when anything about it is off. */
export function parsePing(text) {
  let body;
  try {
    body = JSON.parse(text);
  } catch {
    return null;
  }
  if (body === null || typeof body !== "object" || Array.isArray(body)) return null;
  const keys = Object.keys(body);
  if (keys.length !== KEYS.length || !KEYS.every((k) => keys.includes(k))) return null;
  const { v, os, arch, week, month } = body;
  if (typeof v !== "string" || !VERSION.test(v)) return null;
  if (typeof os !== "string" || !OS.has(os)) return null;
  if (typeof arch !== "string" || !ARCH.test(arch)) return null;
  if (typeof week !== "boolean" || typeof month !== "boolean") return null;
  return { v, os, arch, week, month };
}

const empty = (status) => new Response(null, { status });

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname !== "/v1/active") return empty(404);
    if (request.method !== "POST") return empty(405);

    // Read at most MAX_BODY_BYTES (+1, to tell "too big" apart).
    const reader = request.body?.getReader();
    if (reader === undefined) return empty(400);
    const chunks = [];
    let size = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > MAX_BODY_BYTES) {
        await reader.cancel();
        return empty(413);
      }
      chunks.push(value);
    }
    const bytes = new Uint8Array(size);
    let at = 0;
    for (const c of chunks) {
      bytes.set(c, at);
      at += c.byteLength;
    }

    const ping = parsePing(new TextDecoder().decode(bytes));
    if (ping === null) return empty(400);

    env.ACTIVE.writeDataPoint({
      blobs: [ping.v, ping.os, ping.arch],
      doubles: [ping.week ? 1 : 0, ping.month ? 1 : 0],
      // One index for the whole dataset: no per-install key exists.
      indexes: ["active"],
    });
    return empty(204);
  },
};
