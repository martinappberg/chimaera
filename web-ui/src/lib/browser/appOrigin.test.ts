import { describe, expect, it } from "vitest";
import { ENTER_PATH, appOriginFor, appOriginOf, enterUrl, framePathOf } from "./appOrigin";

const LABEL = "a0123456789abcdef01234567";
const at = (hostname: string, port = "61374", protocol = "http:") => ({ protocol, hostname, port });

describe("appOriginFor", () => {
  it("names the app origin on this window's port from a loopback name", () => {
    expect(appOriginFor(LABEL, at("127.0.0.1"))).toBe(`http://${LABEL}.localhost:61374`);
    expect(appOriginFor(LABEL, at("localhost"))).toBe(`http://${LABEL}.localhost:61374`);
    expect(appOriginFor(LABEL, at("127.0.0.1", ""))).toBe(`http://${LABEL}.localhost`);
  });

  it("stays in path mode wherever *.localhost would not reach this daemon", () => {
    for (const host of ["192.168.1.20", "box.tailnet.example", "node-014", `${LABEL}.localhost`, "[::1]"]) {
      expect(appOriginFor(LABEL, at(host)), host).toBeNull();
    }
    expect(appOriginFor(LABEL, at("127.0.0.1", "61374", "https:"))).toBeNull();
  });

  it("takes only a label's shape", () => {
    for (const bad of [undefined, null, 7, "", "a0123", "b0123456789abcdef01234567", "A0123456789ABCDEF01234567", "a0123456789abcdef0123456g"]) {
      expect(appOriginFor(bad, at("127.0.0.1")), String(bad)).toBeNull();
    }
  });
});

describe("appOriginOf", () => {
  it("reads an app origin's label", () => {
    expect(appOriginOf(new URL(`http://${LABEL}.localhost:61374/lab?x=1#c`))).toEqual({
      label: LABEL,
      origin: `http://${LABEL}.localhost:61374`,
    });
    expect(appOriginOf(new URL(`http://${LABEL.toUpperCase()}.LOCALHOST:1/`))?.label).toBe(LABEL);
  });

  it("is null for every other URL", () => {
    for (const url of [
      "http://127.0.0.1:61374/proxy/p-ab/lab",
      `http://x.${LABEL}.localhost:1/`,
      `http://${LABEL}.localhost.example.com/`,
      `https://${LABEL}.localhost/`,
      "about:blank",
    ]) {
      expect(appOriginOf(new URL(url)), url).toBeNull();
    }
  });
});

describe("enterUrl", () => {
  const origin = `http://${LABEL}.localhost:61374`;

  it("carries the ticket and the page, the fragment after the query", () => {
    expect(enterUrl(origin, "p-abc", "/lab/tree?token=t&x=a b#cell-3")).toBe(
      `${origin}${ENTER_PATH}?t=p-abc&to=${encodeURIComponent("/lab/tree?token=t&x=a b")}#cell-3`,
    );
  });

  it("makes a bare path absolute", () => {
    expect(enterUrl(origin, "p-abc", "lab")).toBe(`${origin}${ENTER_PATH}?t=p-abc&to=%2Flab`);
    expect(enterUrl(origin, "p-abc", "/#token=x")).toBe(`${origin}${ENTER_PATH}?t=p-abc&to=%2F#token=x`);
  });
});

describe("framePathOf", () => {
  const origin = "http://a0123456789abcdef01234567.localhost:61374";

  it("reads where an enter URL lands, never its ticket", () => {
    expect(framePathOf(enterUrl(origin, "p-1", "/lab/tree?x=1#cell"), origin)).toBe("/lab/tree?x=1");
    expect(framePathOf(`${origin}${ENTER_PATH}?t=p-1&to=%2F%2Fevil`, origin)).toBe("/");
  });

  it("reads a plain path on the origin and nothing elsewhere", () => {
    expect(framePathOf(`${origin}/api?y=2`, origin)).toBe("/api?y=2");
    expect(framePathOf("http://127.0.0.1:61374/lab", origin)).toBeNull();
    expect(framePathOf("not a url", origin)).toBeNull();
  });
});
