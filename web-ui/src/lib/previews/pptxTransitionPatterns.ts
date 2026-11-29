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
 *   pattern is carried as the film shows it: per sample (540 across the
 *   height for horizontal bars, 960 across the width for vertical ones,
 *   evenly spaced, each at the middle of its share), where its fade
 *   starts and how long it takes, linear between samples. Bytes: every
 *   start (−0.1 to 0.6 of the duration), then every length (0.4 to 1.2).
 *   Against the films: 1.8 luma levels RMS (horizontal), 1.6 (vertical).
 */

/** Dissolve's grid: columns and rows. */
export const DISSOLVE_GRID = [54, 42] as const;
/** A dissolve cell's fade, as a share of the duration. */
export const DISSOLVE_FADE = 1 / 8;

const DISSOLVE =
  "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" +
  "Bde883pj";

const BARS_HORIZONTAL =
  "fmVRS01OS0tRaIyMfnVxcHBxdGZLO0dUVlVBPUJHQjs3PDxDTVpeYWlpamtoZ2NgYWRhY3efnG5aUVFUVVZUSElNUFJTUko4JyIpNzk6P0ZRV1xfW1Zb" +
  "YGVsg5qVg3Z0dXVzcnd4g4iIiZKbpKWkmWtebnN2a1NXWFZEFw8sT1JZVWFhXllIRVBugZqvqaKRTjY/Z4F+fnx7e3RSQE1xiYuQh3RqXVNPTldnfpuP" +
  "bFlWVlVRTFZ/ul8mGh4vNzExMzE2PEBGUl1la3J1gY+Rko2BeH6DfHt4dnRya1hQW2Zoa2VlbHBua2hlZWVkY2NjYmFfYGBjYFtZWltYVlFLRlJnnLqy" +
  "p5+al5ianZWHiY2NczYqQnKPi4iIiYhyXVRvtr7AvaKGeXqBdmhkV0tHSk5QT01LSU9ZgJJzZFFDQEJCQTApKC5AR05UVVhgcH9/dm5pZWFgYF5aXFhU" +
  "VWustI1zUjw4NDIxMjQnGh0vUWyIr73BwqOJfnl6e3x9f4OFhol1Nx4gMTQ0PUVKU1xncnBscXx/h521uLe2tLSXOB8oUISLi4BYPzc2ODYzMC4sKBoW" +
  "JFKAUzInLTk9Pj9FSE9QU05GQT89Q1qUqqSecTwxQnR+fXd0bmJgXF5iZGNjXVZXZ4G3uIJrZmlrb3J5g4xvQi0jKTI3Pz8/UlxganmOlpWVdkM3Sm9v" +
  "b2ZPOCoqMzk6OUJNWFpaW1daLD5DOysgM0ZRSS8qMzk7Rk07Jy5KWFFHQ0NRUEpGYH6NeXRtbXdrRR8fHR0dHydCVFViZWFGSWpoXDocGxkueI2IfHNw" +
  "cHmNoZ5zJiUsLSkgHBodRHR9a1VFNSEkMjgwKCElKio/Q0BAPjUsJiotOWdwZ2RhbX+Gj5qw3ubGoZRyWEJFRT9EUnBkVDolKzI9e4N1TC4qIx8jIypL" +
  "VlAwHS87RUY2MiwoSl9YQiUxVGZoaG+ClZJnKIvGzbRmODg4OlpiUT8wKB8fIidBSkQ3LC05QTs1Oi0jGx8eIzAyMi4xLTExKic0R088IhoaGhoaGhsa" +
  "GRwbHyEhISAgHx1Kg4d1Px8lLi0mHig2P0dWVVZTbKani1c+TltdV1duhJJ/NC8rKUVjbmJNSUMoKSohIB0bGhosSVlpVUdXTEtDKyIkMYKpqoQuIR0c" +
  "KTM0KiAdIyQhHRsaGSpOXXOGkX05L1hwhXlOTlFLNyJbp7OifmJMJh4hJkJPSDslGRscGxscKTRRla+um5aESCArLiwkH0NtdGllXUYsJiAeHRs3mrCl" +
  "ej8wJilLWVM3HhscIDJFaa7Gu4hWh6uwkVxLRkQ+OjMyL0VnfoePjnY5IiosV4iHfUxERkdJT1pNMh8fHR4eIlyFgWozMml/f3hvX04/NCtLe4+JTR4l" +
  "J1OHhXFcRDgkHiEfP3J4akRDQkNZcoBuPyAjKygkHhsdHjZK";

const BARS_VERTICAL =
  "nYRtXVJSU1dYXF1eX19fX19fX19iZGdramhlY2FfXl1bW1VOSEE5MSojHRgbHyk2Ozk2NTU6OTg7RUdJSExPT09QUVJVVlhYWVhRSkRES1ZeX2Jma21r" +
  "aWVkYWFgYF9fYGFiZGVlZmlpam1tbnBwbGhlZGBZWF1jY2JhYWJfX15cXVNIOzEoJyUjHyAhJSs0NTEuKywxPE9whYiLjI6Sj4qEf3dmVklAPDxARUpH" +
  "PDUyMTdDUF9qcXV6foGCgoODg4GAf36Dj5yptaaPfW9oYmBkamtnZGBdW1NKSUdIS1BVWltbW1teYmdtc3JvbmxqaWdlZWNgXlpaW1pcXmNjZ2lscXFh" +
  "VUtBPTo3Nzc0LCkoLC0rJycnLz1RZHJwbmxra21ub29zgI2ap6mpqamqrrG1t7GHWUU5NTQ2QUxMRUFBQUlTYnJ8a1pLQj08Pj9BQD89PD1CS11xg3FY" +
  "QzUrLTE5QEJAPTs8QDIqLDA0Nzs6PkVTZXaKiYeHh4aCfXp2bFdBMysnJycoJSYmKS4xMTQ1Nzg4ODg4Ojk6PEBCPz05OkBLZX+PjouJiIiGh4mKgGpS" +
  "QTg0NjIvKyQhIiEeHBwfIB0bGBYVGyI3brrBvrq3tKiXjYJ6Z1NCNS4rKCUjIycsNDtARkxSWF1kcXZ3eHt+fHp+f4GEgn98eHdiRTEpKCkrKy8yMzEv" +
  "MDM2OT1BQzgxLSspIx8ZFhsmSoy5u7q5ubOcfmleXFxeY2doZ2dlZ211foaNjY+RkpOPioeFgoJ+fn57enl6e3p5e3uAiJOisby9v8HDwLKhloyCenFm" +
  "XltZXGVpZ2VjZmx1g5OkrKikoZ6TWDgqJigsMDQ3NDEuLCstMDdDR0VDQT9BRlFbYGFjZmdnZGFeW1hORUI/QEFDREZFQ0A9OTUtJiEfICEiIyUnKScn" +
  "LTg/R1NUUVJXWVdYWFhYWFdZW1xWTk9WVVBRWlpZVlleYWBgYGBgYGBiZGRgXlxZVVRRUU9QUVJTUk5AP0NISk1RUlNcb46opG5IOjIxMjc9Qz44MzIy" +
  "Nz9JU1dKQDQsKS0wNDg6OTg3Nz07Q01eY2ZqcHJycXBwcnZ1c3NxcV1LQ0BAQEBAQUJDREM9Oz9ERUNAQD4/QURFSUxRVV1iWVBIQT09PTs6OjQvKycm" +
  "JCQkJC06VHOLj5CQkZGOi4iFf3hxa2NpdIqju729vb26n3xnW1dXWVpbXF1dXV5hanB7iomGh4eFeGtdUU5RVFpdYV1YVlNJQEA7NTExMzMxMjQ2ODtG" +
  "VWl4Plpzg5CIf21eTUhFQkFAQEBAQEA9OzczOUNOWGBobXN5fIKKkZihqrG5v8S3pHY+KCkuMzQwQVtlYllKPSsdHR0cGxscHh0hICMoMDI/QkBCSEZC" +
  "PDo8PkJDRkZISk1NS0VAOjQzMi8vLiorKyksPVBkbXVyZkIiHBwdGhkmNUZWXGh1go6XmJudo52UgV86MkZUY2xsY1MxHR8fIiUlKCwyN0BTZHJ8e3Je" +
  "SDNDcZOkraicjX1waWRfW1hVUlBPUFZcYWdiVkc6Lj5WaXh/e3FSKRodHR8gK092hZCLgGhROzc3Nzc1MCwnISEhHhwbGhocGxsoOUxZYVtOOCwuKiko" +
  "JicyOT49NzIsIxoqVXOBhoaJjY2NhXVgSj1GT1ddXFVOSU5MQDUrISInLDEzMi4qKC9dj6OvrqeUXCMoSml1fHZrWkg+UWN0fYF+eHJrbHN5foF9dF9K" +
  "NkplfIuUi3tZOSgnKzAuK2qXpamhloOEgHtqXlVFPzcuIhweICEjK0JaaW90cnBvc2hbRSscHBobGhkZGRkZHCcvNjk+SVBeYmBbQisdHB0dHR0fICEi" +
  "LEBZaXFycYKSnqCVhYKGiYaJkZ2otL3Fw8CtdSQaHh4gICk5Pj8/U2l7iZSkrrvExLafelVLRD43MjU0KyktLismJyolJCQiKj9UZnKFm5uFaV1QRjIo" +
  "JCIkJSUiISIhK2CHm6Wpr7S8wL21kUscGhsdGSA1U2duaF9ROyomKSoxMzErJSAdJCcsLzI2Oz9CREVISEhHPDMmHCQyOkdJRj4xIxscICIlKDdKVV1p" +
  "cnyHkIuCaTMdLEJZX2BWSDgmHSImKSs0b42VjomFgX17iJejrbGmk2s2JiYnKSswMywjICIhHx0dICIkJi5XgJekpJ6XkImJio6RlJqiqbCxraehnZeK" +
  "e39/d2tqc3BqYUwvHyEeHR0dHSAgHyFAbX1/gXxqPjIzNjIsLC4uLi4uLi4tKysvMDM2NzEsIxwZGhoZHTyHoKionpKAfXx1YkEqLmWIj46Ge2JFLEBb" +
  "dIKHg3pvZGBueYaPjoFyYU1GSU1QUlR9i42BdGVROi4vMDAxNj9KVV1jYXeLk5aWlpaWkY6Jg4B9bkomGxscGhocHR4hICUoLConLC41PD45N0BJVG2F" +
  "lqOmqKioqJ+Qc1I4MzEuLC06SFRfaHB4foeBd2BEKiYlIiElO1xsdnVxaWViXlVXWFpYVF9gWVVNOCgfKDM+RURCPjg1NUheanZ9e2hgaGxtanR8dm5m" +
  "XFdPQzEi";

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
