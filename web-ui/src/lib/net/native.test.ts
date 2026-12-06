import { describe, expect, it } from "vitest";
import { postDroppedFiles, revealLabel, type WebView2Files } from "./native";

describe("revealLabel", () => {
  it("uses each platform's own words", () => {
    expect(revealLabel("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15")).toBe("Reveal in Finder");
    expect(revealLabel("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/130.0")).toBe("Show in Explorer");
    expect(revealLabel("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15")).toBe("Show in File Manager");
  });
});

/** A WebView2 channel that records each post and refuses any batch holding a name in `refuse`. */
function channel(refuse: string[] = []) {
  const posts: { message: unknown; names: string[] }[] = [];
  const view: WebView2Files = {
    postMessageWithAdditionalObjects(message, objects) {
      const names = objects.map((file) => file.name);
      if (names.some((name) => refuse.includes(name))) throw new Error("cannot post that");
      posts.push({ message, names });
    },
  };
  return { view, posts };
}

const file = (name: string) => new File(["x"], name);

describe("postDroppedFiles", () => {
  it("posts the whole drop at once, as an object message under its id", () => {
    const { view, posts } = channel();
    expect(postDroppedFiles(view, "id-1", [file("a.txt"), file("b.txt")])).toBe(1);
    expect(posts).toEqual([{ message: { chimaeraDrop: "id-1" }, names: ["a.txt", "b.txt"] }]);
  });

  it("falls back to a post a file when the batch is refused, skipping what is refused", () => {
    const { view, posts } = channel(["folder"]);
    expect(postDroppedFiles(view, "id-2", [file("a.txt"), file("folder"), file("b.txt")])).toBe(2);
    expect(posts.map((post) => post.names)).toEqual([["a.txt"], ["b.txt"]]);
    expect(posts.every((post) => (post.message as { chimaeraDrop: string }).chimaeraDrop === "id-2")).toBe(true);
  });

  it("posts nothing for an empty drop or one whose only entry is refused", () => {
    const { view, posts } = channel(["folder"]);
    expect(postDroppedFiles(view, "id-3", [])).toBe(0);
    expect(postDroppedFiles(view, "id-3", [file("folder")])).toBe(0);
    expect(posts).toEqual([]);
  });

  it("posts no more than the shell takes", () => {
    const { view, posts } = channel();
    const many = Array.from({ length: 40 }, (_, i) => file(`${i}.txt`));
    expect(postDroppedFiles(view, "id-4", many)).toBe(1);
    expect(posts[0].names).toHaveLength(32);
  });
});
