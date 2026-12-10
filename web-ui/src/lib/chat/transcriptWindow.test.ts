import { describe, expect, it } from "vitest";
import {
  advanceTailWindow,
  autoPageEarlier,
  followAfterScroll,
  keepInReach,
  pageEarlier,
  pageAround,
  pageLater,
  prefetchPage,
  restoreVirtualWindow,
  restoreWindow,
  spacerNeedsRebalance,
  spacerTarget,
  spacerZeroForTailFill,
  tailWindow,
  toArrayCoords,
  TRANSCRIPT_PAGE,
  TRANSCRIPT_WINDOW,
  trimShift,
  type TranscriptWindow,
} from "./transcriptWindow";

describe("transcript DOM window", () => {
  it("starts at the newest page", () => {
    expect(tailWindow(500)).toEqual({ start: 436, end: 500 });
    expect(tailWindow(20)).toEqual({ start: 0, end: 20 });
  });

  it("keeps a visible live tail rendering while staying bounded", () => {
    expect(advanceTailWindow({ start: 436, end: 500 }, 501)).toEqual({
      start: 436,
      end: 501,
    });
    expect(advanceTailWindow({ start: 436, end: 501 }, 700)).toEqual({
      start: 508,
      end: 700,
    });
  });

  it("pages backward without retaining unbounded newer DOM", () => {
    let current: TranscriptWindow = tailWindow(500);
    for (let i = 0; i < 8; i += 1) {
      current = pageEarlier(current, 500).settled;
      expect(current.end - current.start).toBeLessThanOrEqual(TRANSCRIPT_WINDOW);
    }
    expect(current).toEqual({ start: 0, end: 192 });
  });

  it("fills a short viewport without abandoning live-tail follow", () => {
    expect(autoPageEarlier(tailWindow(500), 500, true)).toEqual({
      expanded: { start: 372, end: 500 },
      settled: { start: 372, end: 500 },
      preserveTail: true,
    });
    expect(autoPageEarlier({ start: 308, end: 500 }, 500, true)).toBeNull();
  });

  it("treats a reader at the top as ordinary history paging", () => {
    expect(autoPageEarlier({ start: 308, end: 500 }, 500, false)).toEqual({
      expanded: { start: 244, end: 500 },
      settled: { start: 244, end: 436 },
      preserveTail: false,
    });
  });

  it("pages forward again and returns to the live tail", () => {
    let current: TranscriptWindow = { start: 0, end: 192 };
    for (let i = 0; i < 8; i += 1) {
      current = pageLater(current, 500).settled;
      expect(current.end - current.start).toBeLessThanOrEqual(TRANSCRIPT_WINDOW);
    }
    expect(current).toEqual({ start: 308, end: 500 });
  });

  it("repairs a saved range after the reducer compacts", () => {
    expect(restoreWindow({ start: 300, end: 492 }, 120)).toEqual({ start: 0, end: 120 });
  });
});

describe("virtual-coordinate cursors across cap trims", () => {
  it("restores a cursor saved before later trims to the same rows", () => {
    // Saved at array [1800,1992] when 100 blocks were already trimmed
    // (virtual [1900,2092]); 60 more were trimmed while the view was parked.
    expect(toArrayCoords({ start: 1900, end: 2092 }, 160, 2000)).toEqual({
      start: 1740,
      end: 1932,
    });
  });

  it("is the identity while nothing has been trimmed", () => {
    expect(toArrayCoords({ start: 436, end: 500 }, 0, 500)).toEqual({ start: 436, end: 500 });
  });

  it("clamps a window straddling the trim point to the array front", () => {
    expect(toArrayCoords({ start: 100, end: 292 }, 150, 2000)).toEqual({ start: 0, end: 142 });
  });

  it("rejects a window whose rows were all trimmed away", () => {
    expect(toArrayCoords({ start: 0, end: 192 }, 500, 2000)).toBeNull();
  });

  it("rejects a cursor stranded beyond the transcript by a reset/rewind", () => {
    expect(toArrayCoords({ start: 2400, end: 2592 }, 100, 2100)).toBeNull();
    // Partially beyond: what survives is kept, clamped to the tail.
    expect(toArrayCoords({ start: 2100, end: 2292 }, 100, 2100)).toEqual({
      start: 2000,
      end: 2100,
    });
  });
});

describe("restoreVirtualWindow (the one stale-cursor restore policy)", () => {
  it("restores a deep-history cursor across later trims", () => {
    // Saved at array [1800,1992] with 100 already trimmed; 60 more trimmed
    // while parked — same rows, shifted coordinates.
    expect(restoreVirtualWindow({ start: 1900, end: 2092 }, 160, 2000)).toEqual({
      start: 1740,
      end: 1932,
    });
  });

  it("floors a straddling sliver to one full page", () => {
    // Only 2 rows of the saved window survive the trim point. A 2-row window
    // would strand the compat (no-IntersectionObserver) path in a sliver.
    expect(restoreVirtualWindow({ start: 100, end: 292 }, 290, 2000)).toEqual({
      start: 0,
      end: TRANSCRIPT_PAGE,
    });
  });

  it("discards a cursor with nothing surviving", () => {
    expect(restoreVirtualWindow({ start: 0, end: 192 }, 500, 2000)).toBeNull();
  });
});

describe("trim shift for a mounted window", () => {
  it("relabels without loss while the trim stays behind the window", () => {
    expect(trimShift({ start: 130, end: 322 }, 65)).toEqual({
      window: { start: 65, end: 257 },
      lost: 0,
    });
  });

  it("drops exactly the trimmed head rows when the trim reaches into it", () => {
    // Width shrinks by `lost`, so the range and the rendered slice (which
    // must drop the same rows) stay in step: end − start === slice length.
    expect(trimShift({ start: 10, end: 202 }, 75)).toEqual({
      window: { start: 0, end: 127 },
      lost: 65,
    });
  });

  it("signals a fully-trimmed window — the caller falls back to the tail", () => {
    expect(trimShift({ start: 0, end: 192 }, 192)).toBeNull();
    expect(trimShift({ start: 0, end: 192 }, 500)).toBeNull();
  });
});

describe("scroll prefetch", () => {
  const history = { start: 300, end: 492 };
  const edges = (above: number, below: number) => ({ above, below, viewport: 700 });

  it("mounts the earlier page before a reader scrolling up reaches the edge", () => {
    expect(prefetchPage(edges(1300, 9000), history, 2000, -1)).toBe("earlier");
    expect(prefetchPage(edges(1500, 9000), history, 2000, -1)).toBeNull();
    // Inside the spacer: the rendered rows start below the viewport top.
    expect(prefetchPage(edges(-400, 9000), history, 2000, -1)).toBe("earlier");
  });

  it("mounts the later page for a reader scrolling back down", () => {
    expect(prefetchPage(edges(9000, 1000), history, 2000, 1)).toBe("later");
    expect(prefetchPage(edges(9000, 1000), { start: 1808, end: 2000 }, 2000, 1)).toBeNull();
  });

  it("only prefetches in the direction of travel, so a short window cannot ping-pong", () => {
    expect(prefetchPage(edges(100, 100), history, 2000, -1)).toBe("earlier");
    expect(prefetchPage(edges(100, 100), history, 2000, 1)).toBe("later");
    expect(prefetchPage(edges(100, 100), { start: 0, end: 192 }, 2000, -1)).toBeNull();
  });
});

describe("keeping the rows near the reader", () => {
  it("keeps a page write from discarding rows within reach, never widening past the expanded range", () => {
    // Paging earlier from [500, 692): the plain cap would drop [628, 692).
    const earlier = pageEarlier({ start: 500, end: 692 }, 2000);
    expect(earlier.settled).toEqual({ start: 436, end: 628 });
    // The reader's rows run to 660: they stay; the rest past them still goes.
    expect(keepInReach(earlier, { start: 540, end: 660 })).toEqual({ start: 436, end: 660 });
    // Rows in reach beyond what the page ever held cannot widen it.
    expect(keepInReach(earlier, { start: 540, end: 900 })).toEqual({ start: 436, end: 692 });
    // Nothing near the reader mounted: the plain cap.
    expect(keepInReach(earlier, null)).toEqual(earlier.settled);
  });

  it("mirrors for a later page, which discards from the top", () => {
    const later = pageLater({ start: 500, end: 692 }, 2000);
    expect(later.settled).toEqual({ start: 564, end: 756 });
    expect(keepInReach(later, { start: 530, end: 640 })).toEqual({ start: 530, end: 756 });
    expect(keepInReach(later, { start: 100, end: 640 })).toEqual({ start: 500, end: 756 });
  });
});

describe("history spacer", () => {
  it("stands in for the modelled earlier history, none once it is all mounted", () => {
    expect(spacerTarget(0, 20)).toBe(0);
    expect(spacerTarget(500, 0)).toBe(0);
    expect(spacerTarget(500, 20)).toBe(10000);
    expect(spacerTarget(1e9, 40)).toBe(4_000_000);
  });

  it("mounts one page around a far jump's target, clamped to the transcript", () => {
    expect(pageAround(500, 2000)).toEqual({ start: 484, end: 548 });
    expect(pageAround(3, 2000)).toEqual({ start: 0, end: 64 });
    expect(pageAround(1990, 2000)).toEqual({ start: 1936, end: 2000 });
    expect(pageAround(10, 30)).toEqual({ start: 0, end: 30 });
  });

  it("re-sizes only when blank, overdrawn, starved, or bloated", () => {
    expect(spacerNeedsRebalance(0, 0)).toBe(false);
    expect(spacerNeedsRebalance(40, 0)).toBe(true);
    expect(spacerNeedsRebalance(-300, 0)).toBe(true);
    expect(spacerNeedsRebalance(-300, 9000)).toBe(true);
    expect(spacerNeedsRebalance(10000, 10000)).toBe(false);
    expect(spacerNeedsRebalance(7000, 10000)).toBe(true);
    expect(spacerNeedsRebalance(16000, 10000)).toBe(true);
    // Small drifts wait: every re-size moves the scrollbar thumb.
    expect(spacerNeedsRebalance(8000, 10000)).toBe(false);
    expect(spacerNeedsRebalance(14000, 10000)).toBe(false);
    expect(spacerNeedsRebalance(100, 40)).toBe(false);
    // …but an empty spacer under a real target is always sized.
    expect(spacerNeedsRebalance(0, 150)).toBe(true);
  });

  it("never zeros the spacer once a short folded tail reaches the window cap", () => {
    // Still room to auto-fill backward while following the tail.
    expect(spacerZeroForTailFill(tailWindow(500), 500, true)).toBe(true);
    // At the 192-block cap with earlier history above: sentinel stops filling,
    // so the spacer must remain sized or the reader cannot scroll up.
    expect(spacerZeroForTailFill({ start: 308, end: 500 }, 500, true)).toBe(false);
    // Not following the tail: never zero.
    expect(spacerZeroForTailFill(tailWindow(500), 500, false)).toBe(false);
  });
});

describe("followAfterScroll", () => {
  const base = {
    atBottom: true,
    atLiveEdge: true,
    distanceFromEnd: 0,
    top: 400,
    moved: true,
    up: false,
    byReader: true,
    running: true,
    hasEarlier: true,
  };

  it("breaks bottom-follow immediately on a gentle upward reader scroll while streaming", () => {
    expect(followAfterScroll({ ...base, up: true, distanceFromEnd: 12 })).toEqual({
      atBottom: false,
      held: false,
    });
  });

  it("breaks bottom-follow at top=0 when overflow is under 40px and earlier history exists", () => {
    expect(followAfterScroll({ ...base, up: true, top: 0, distanceFromEnd: 18 })).toEqual({
      atBottom: false,
      held: false,
    });
  });

  it("re-attaches when scrolling back down into the 40px tail band", () => {
    expect(
      followAfterScroll({ ...base, atBottom: false, up: false, distanceFromEnd: 24 }),
    ).toEqual({
      atBottom: true,
      held: false,
    });
  });

  it("still holds follow on non-reader streaming shrinks and late WebKit echoes, without trapping idle scrolls", () => {
    expect(
      followAfterScroll({ ...base, up: true, byReader: false, distanceFromEnd: 80 }),
    ).toEqual({
      atBottom: true,
      held: true,
    });
    // Idle non-reader upward scroll (e.g. long scrollbar drag or Shift+Tab
    // focusing an earlier transcript button) is allowed to leave the bottom.
    expect(
      followAfterScroll({ ...base, running: false, up: true, byReader: false, distanceFromEnd: 120 }),
    ).toEqual({
      atBottom: false,
      held: false,
    });
    expect(
      followAfterScroll({ ...base, moved: false, up: false, byReader: false, distanceFromEnd: 80 }),
    ).toEqual({
      atBottom: true,
      held: true,
    });
  });
});
