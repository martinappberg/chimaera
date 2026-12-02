import { describe, expect, it } from "vitest";
import { buildIndex } from "../knowledge/entries";
import { providerLabels } from "../knowledge/overview";
import { sample } from "../knowledge/snapshot.fixture";
import { todoRows, todoStatus, todoTone } from "./todo";

describe("todoRows", () => {
  const k = sample();
  const idx = buildIndex(k);

  it("leads with Open work, then the other open to-dos; never a closed one", () => {
    const { rows, total } = todoRows(idx);
    expect(total).toBe(3);
    expect(rows.map(todoStatus)).toEqual(["in-progress", "blocked", "open"]);
  });

  it("respects the limit", () => {
    expect(todoRows(idx, 1).rows).toHaveLength(1);
  });

  it("tones a status only by the provider's words", () => {
    const labels = providerLabels(k);
    expect(todoTone(labels, "blocked")).toBe("neutral");
    expect(todoTone(labels, "supported by F-1")).toBe("good");
  });
});
