import { describe, expect, it } from "vitest";
import { pdfReadingTop, readingPlace } from "./readingPlace";

describe("document reflow", () => {
  it("keeps the partly read block and fraction without walking the article", () => {
    let reads = 0;
    const at = readingPlace(10_000, (i) => {
      reads++;
      return { top: i * 100, bottom: i * 100 + 80, height: 80 };
    }, 397_320);
    expect(at?.index).toBe(3973);
    expect(at?.offsetAt(160)).toBe(-40);
    expect(reads).toBeLessThan(17);
  });

  it("keeps a gap above a paragraph and tolerates an empty article", () => {
    const rect = () => ({ top: 24, height: 80, bottom: 104 });
    expect(readingPlace(1, rect, 20)?.offsetAt(100)).toBe(4);
    expect(readingPlace(0, rect, 0)).toBeNull();
  });

  it("keeps a PDF point through a width and height change with fixed page gaps", () => {
    const top = pdfReadingTop(8103, 8110, 5110, 0.625, 831, 600);
    expect(top + 200 - 5110).toBe(270 * 0.625);
    expect(pdfReadingTop(top, 5110, 8110, 1 / 0.625, 600, 831)).toBe(8103);
    expect(pdfReadingTop(0, 14, 14, 2, 600, 600)).toBe(0);
  });
});
