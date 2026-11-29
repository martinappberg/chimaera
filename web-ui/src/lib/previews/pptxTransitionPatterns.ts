/**
 * The patterns PowerPoint dissolves and draws random bars with in a slide
 * transition, read off its own films. Both are fixed: every film shows the
 * same cells and bars in the same order (PowerPoint for Mac 16.115, decks
 * `v5-t3`, `v6-t1`, `v6-t2`, `v6-t3`: two decks, 0.5 to 4 s, 16:9 and 4:3;
 * dissolve's cell starts agree within 0.0015 of the duration, the bars'
 * line profiles correlate at 0.9999), so the viewer carries them.
 *
 * - Dissolve: 54 × 42 cells over the slide whatever its shape, each fading
 *   in on smoothstep over an eighth of the duration from its own start,
 *   the starts spread evenly over the first seven eighths. One byte a
 *   cell, row by row from the top left: the start over 0–7/8.
 * - Random bars: every bar fades in on smoothstep over half the duration;
 *   about 70 bars across the slide, finer than the film resolves, so the
 *   pattern is carried as the film shows it: per sample (270 across the
 *   height for horizontal bars, 480 across the width for vertical ones,
 *   evenly spaced, each at the middle of its share), where its fade
 *   starts and how long it takes, linear between samples. Bytes: every
 *   start (−0.1 to 0.6 of the duration), then every length (0.4 to 1.2).
 *   Against the films: 1.9 luma levels RMS (horizontal), 1.6 (vertical).
 */

/** Dissolve's grid: columns and rows. */
export const DISSOLVE_GRID = [54, 42] as const;
/** A dissolve cell's fade, as a share of the duration. */
export const DISSOLVE_FADE = 1 / 8;

const DISSOLVE =
  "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" +
  "Bde883pj";

const BARS_HORIZONTAL =
  "a0xOSl+Pd3FvbDxUVjxGPDtBU19pbWdgZGGUd1JTVkhNUVM8IjY6RFZeVV9ok4d0dXF3iIiZpaNdcnNUVh4gUVRjXURmk6udOVh+e3taRIiOd2FQVHaY" +
  "XFZSULYtGzYxLztDWmp0jpKEfHx4dG9PZWtjcGxkZWNjYGBjXFtYUkVfvKubl52KjY4qZIyIiWFjvsGLeXtlTklRTUhXmmVFQkQqK0ZUV2uAcGZgXltV" +
  "Yb56PjUwMxopaqe/qoB5e3+FiEIbNTlHWnFse4Kwt7SuIkOKiEM2NjEsGx+ENys9PkZPUEI9UaueQTp/e3FhXWRkWGOqjWdrcoF+MCU2QU1fc5aVSUNw" +
  "aj0pOThLW1xYOj4dRE8qN0JDKFdIQlFGd3xue1QfGx48U2ZPZmAfGW2Kd3CIpC0pKh0bb29IJy8xIyo7QEAvKi5wZGaFmdfTmGBDPUhoQCkyhlwsICNE" +
  "Vxo4STIjXEkoZGh+lyu/wT04VlYyIiI7Ri43PDwmHx8xLS4zJkNEGhoaGxkaIB8hHn59HSonJT5UVFCpZ0pdVYCKLiZeZkguKiEcGURlQlRJIiSklSEZ" +
  "MS4eJB4cJFuChyZrhk5RJ5+pYy0hPUkqGxsbMomzll8qLR1oamIyIh0grogzIlk+HB5BpcFSpp1LRTwyO3uOfiEuhYRCRUxSHx0eSYRAXn9wUTc6jmgi" +
  "P4pjPhwgbXBCQ212ICojGhtJ";

const BARS_VERTICAL =
  "iWBRVlteX19fX2NraGNgXVtRQzMlFx4zOTU5OURJS09QUlVXWkxCU11kbWlkYWBfYWNlaWltcG1mYVliY2FgX1xLMycjICQyMisvR4KLjZCFe1lCO0RJ" +
  "NjFAW3F5gYKDgn+BmLSVcWRha2RdVUlIT1lbW2Frcm5qaGRgW1pbYmdqdVhDOzc1KCorJytLcm9rbG9xi6Wpqa61uWA5MzxNQkBPbm9PPz5APz1BWIJc" +
  "Ny03Qj08Nis0Oz1PcomHh394XTcnJyUlLTI1ODg4ODtCPjlIeY2JiIeKb0Q0My0hIRwgHhkUH1PCu7Scg2xFLykkJjI+SlZidXh9eX+Df3lpNSgrLzIw" +
  "Mjk/Oy4qIBYicLu5uIdfXGJoZ2VyhI2QlYqGgn57ent4eoSevL3CtpiEdGBYY2hjan+gqKKcPSYsMzUuKi9CRUFATWBjZ2VfWUc/QURFQDovIiAiJCkn" +
  "NEVWUlhYWFhXXE9UT1dZWGFgYGBiZF5aU1JQUlNBQEpQUWqigT0xNkI5MjVHWUEtLDM5ODc7SWJpcnFwdXRvYkRAQEFCRTxDQ0A9REhQW1tKPz05NSwm" +
  "JCQ4aY+QkYuGeW1lhLe9vadrWFlbXV1fboaIiH5gTlNdXlZMQDUxNDI1OVB0U4GMclFGQkBAQDwzQFVncnyHlqe3xqpIKjMxVmFNMR0cGh0hIS47QElE" +
  "Oj5ERklNRjwzLy8qKTdgdGgnHBshQV5yjJidn4dAQmBtWh4dJSgxO2F6dk46jq2fgWlgWFNPVWBlTC5Qdn1eHB0hRIGObUA3NzEpIR8dGRwkRmFRLCoq" +
  "JDc+MyYicIeJjYllO01cV0hNNyEnMTEqJoeuq3MiYnxvTU1vgXhtcnx+ZTdgiY1gKCouWKOkg4FtV0IuGx8hO2V0cHNgLxoZGRkZJjU8TWJcLx4eHR4h" +
  "O2ZyfZuYhImFmrLGxJIaHSE2QE54kavCuYVNQDM2KC4mKiQiOWF/n29UNiYhJiEhT5aos8C5aRocGkltYEAmKjMuISErMDtAREhJNR0xRUgzGSEmM1Jn" +
  "eI6JPCZVYksqIigriZKFfYWhtJw+KCktLx4hHR8jKXakn5KJjZOgr66jmnx/cHJrUSAeHR0hH2Z/f0szNCouLi4sKzE1MyQaGhl+qp+DfWkuUY6HaC1W" +
  "f4VyXniNhWVITVF0kHhWLjAxPlNlcpKWlpKMf3QsHBkdHCAmKiwzPDdIaZKmqKiSXDMuKkReb3yFZy4lITNpdmpiVVlaXlxPKiI8REA1RGd9bWdtcHhp" +
  "WEYm";

function bytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

let dissolve: Float32Array | null = null;
/** Each dissolve cell's start, a share of the duration, row by row. */
export function dissolveStarts(): Float32Array {
  if (dissolve === null) dissolve = Float32Array.from(bytes(DISSOLVE), (b) => (b / 255) * (1 - DISSOLVE_FADE));
  return dissolve;
}

const bars = new Map<boolean, { start: Float32Array; length: Float32Array }>();
/** Random bars' samples across the slide (`horizontal`: bars across, the
 *  samples down its height): each one's fade start and length, shares of
 *  the duration. */
export function barSamples(horizontal: boolean): { start: Float32Array; length: Float32Array } {
  let s = bars.get(horizontal);
  if (s === undefined) {
    const b = bytes(horizontal ? BARS_HORIZONTAL : BARS_VERTICAL);
    const n = b.length / 2;
    s = { start: Float32Array.from(b.subarray(0, n), (v) => -0.1 + (v / 255) * 0.7), length: Float32Array.from(b.subarray(n), (v) => 0.4 + (v / 255) * 0.8) };
    bars.set(horizontal, s);
  }
  return s;
}
