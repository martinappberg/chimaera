/**
 * Which shapes Morph pairs between two slides (the timing contract's R34,
 * `fixtures/pptx-timing/README.md`): read from the two slide parts alone,
 * so the viewer and the PowerPoint plugin's parser name the same pairs.
 * Pure, capped, never throws.
 */

/** A top-level shape as Morph compares it. */
export interface MorphShape {
  /** Its `p:cNvPr@id` (R3). */
  id: string;
  name: string;
  /** What must be equal for two shapes to pair without a `!!` name. */
  kind: string;
  content: string;
  /** What makes two shapes of one kind and content look the same. */
  look: string;
  /** Twice its centre, in EMU (exact integers). */
  cx2: number;
  cy2: number;
}

export type MorphRule = "name" | "look" | "kind";

/** The pairs of one Morph, the incoming slide's shapes in draw order. */
export interface MorphPairs {
  /** Shape ids: `from` on the slide shown before, `to` on this one. */
  pairs: { from: string; to: string; by: MorphRule }[];
  /** Shapes of the slide before with no partner (they fade out). */
  leave: string[];
  /** Shapes of this slide with no partner (they fade in). */
  arrive: string[];
}

/** A slide part's top-level shapes, in draw order. `rels` maps the part's
 *  relationship ids to their targets (a picture's content is its image). */
export function morphShapes(_slideXml: string, _rels?: ReadonlyMap<string, string>): MorphShape[] {
  return [];
}

/** R34: the pairs between the slide shown before (`prev`) and this one. */
export function morphPairs(prev: readonly MorphShape[], cur: readonly MorphShape[]): MorphPairs {
  return { pairs: [], leave: prev.map((s) => s.id), arrive: cur.map((s) => s.id) };
}
