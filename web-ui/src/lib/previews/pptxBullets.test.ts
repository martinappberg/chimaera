import { describe, expect, it } from "vitest";
import { bulletLook } from "./pptxBullets";

/** Which weight and slant a marker takes from its first run. Finding the
 *  markers on a drawn slide is verified live. */
describe("a bullet takes its first run's weight and slant", () => {
  const plain = { fontWeight: "", fontStyle: "" };

  it("bold and italic come over; a regular run changes nothing", () => {
    expect(bulletLook(plain, { fontWeight: "bold", fontStyle: "" })).toEqual({ fontWeight: "bold" });
    expect(bulletLook(plain, { fontWeight: "700", fontStyle: "italic" })).toEqual({ fontWeight: "700", fontStyle: "italic" });
    expect(bulletLook(plain, { fontWeight: "", fontStyle: "italic" })).toEqual({ fontStyle: "italic" });
    expect(bulletLook(plain, plain)).toBeNull();
    expect(bulletLook(plain, { fontWeight: "normal", fontStyle: "normal" })).toBeNull();
    expect(bulletLook(plain, { fontWeight: "400", fontStyle: "" })).toBeNull();
    expect(bulletLook(plain, { fontWeight: "600", fontStyle: "" })).toEqual({ fontWeight: "600" });
  });

  it("what the renderer already set on the marker stays", () => {
    expect(bulletLook({ fontWeight: "normal", fontStyle: "" }, { fontWeight: "bold", fontStyle: "" })).toBeNull();
    expect(bulletLook({ fontWeight: "", fontStyle: "normal" }, { fontWeight: "bold", fontStyle: "italic" })).toEqual({ fontWeight: "bold" });
  });

  it("a weight that is no weight is ignored", () => {
    expect(bulletLook(plain, { fontWeight: "var(--x)", fontStyle: "oblique 40deg" })).toBeNull();
    expect(bulletLook(plain, { fontWeight: "99999", fontStyle: "" })).toBeNull();
    expect(bulletLook(plain, { fontWeight: "9999", fontStyle: "" })).toBeNull();
  });
});
