/** A viewer opts in its content area, never the surrounding workbench. */
export interface VisualView {
  label: string;
  pixels?: "image" | "pdf";
  snapshot?: () => Promise<{ png: string } | null>;
}

// A rendered document can supply arbitrary attributes. Only a host component
// can register a capture target.
const views = new WeakMap<HTMLElement, VisualView>();

export function visualView(node: HTMLElement, info: VisualView | null) {
  function update(value: VisualView | null) {
    node.toggleAttribute("data-visual-view", value !== null);
    if (value) views.set(node, value);
    else views.delete(node);
  }
  update(info);
  return { update, destroy: () => update(null) };
}

export function visibleBox(node: HTMLElement) {
  const r = node.getBoundingClientRect();
  let left = Math.max(0, r.left), top = Math.max(0, r.top);
  let right = Math.min(innerWidth, r.right), bottom = Math.min(innerHeight, r.bottom);
  for (let p = node.parentElement; p; p = p.parentElement) {
    const style = getComputedStyle(p);
    const b = p.getBoundingClientRect();
    if (style.overflowX !== "visible") {
      left = Math.max(left, b.left);
      right = Math.min(right, b.right);
    }
    if (style.overflowY !== "visible") {
      top = Math.max(top, b.top);
      bottom = Math.min(bottom, b.bottom);
    }
  }
  return right > left && bottom > top ? new DOMRect(left, top, right - left, bottom - top) : null;
}

export function focusedVisual() {
  const layer = typeof document !== "undefined" && document.querySelector?.(".pane.focused .layer.active");
  if (!layer) return null;
  let best: { node: HTMLElement; info: VisualView; box: DOMRect; mark: HTMLElement | null } | null = null;
  for (const node of layer.querySelectorAll<HTMLElement>("[data-visual-view]")) {
    const info = views.get(node);
    if (!info || node.closest("[inert], [hidden]") || getComputedStyle(node).visibility !== "visible") continue;
    const box = visibleBox(node);
    if (!box) continue;
    // An extension can embed several viewers. A marked one wins, then
    // prefer its actual content over the surrounding extension controls.
    const mark = node.querySelector<HTMLElement>("[data-visual-mark]");
    const ownMark = mark?.closest("[data-visual-view]") === node ? mark : null;
    if (best && !ownMark && (best.mark || (!best.node.contains(node) &&
        best.box.width * best.box.height >= box.width * box.height))) continue;
    best = { node, info, box, mark: ownMark };
  }
  return best;
}

type Target = NonNullable<ReturnType<typeof focusedVisual>>;
const MAX_SIDE = 1440;

function surface(width: number, height: number) {
  const scale = Math.min(1.5, MAX_SIDE / Math.max(width, height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(width * scale));
  canvas.height = Math.max(1, Math.round(height * scale));
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  return { canvas, ctx, scale };
}

function raster({ node, box, info }: Target) {
  const { canvas, ctx, scale } = surface(box.width, box.height);
  const sources = node.querySelectorAll<HTMLImageElement | HTMLCanvasElement>(
    info.pixels === "image" ? ":scope > img[alt]" : "canvas.pdf-canvas",
  );
  let drawn = false;
  for (const source of sources) {
    const r = source.getBoundingClientRect();
    if (!r.width || !r.height || r.bottom <= box.top || r.top >= box.bottom || r.right <= box.left || r.left >= box.right) continue;
    ctx.drawImage(source, (r.left - box.left) * scale, (r.top - box.top) * scale, r.width * scale, r.height * scale);
    drawn = true;
  }
  return drawn ? canvas : null;
}

async function render({ node, box, info }: Target) {
  const bounds = node.getBoundingClientRect();
  const x = box.left - bounds.left, y = box.top - bounds.top;
  const { width, height } = box;
  if (info.snapshot) {
    const shot = await info.snapshot();
    if (!shot) return null;
    const image = new Image();
    image.src = "data:image/png;base64," + shot.png;
    await image.decode();
    const { canvas, ctx, scale } = surface(width, height);
    ctx.drawImage(image, -x * scale, -y * scale, bounds.width * scale, bounds.height * scale);
    return canvas;
  }
  // Only clone the registered subtree and its layout ancestors. Do not
  // follow frames, paint forms or copy sibling panes into the scratch DOM.
  if (node.querySelectorAll("*").length > 5000) return null;
  let backgroundColor = "#fff";
  for (let element: HTMLElement | null = node; element; element = element.parentElement) {
    const color = getComputedStyle(element).backgroundColor;
    if (color !== "rgba(0, 0, 0, 0)" && color !== "transparent") {
      backgroundColor = color;
      break;
    }
  }
  const { default: paint } = await import("html2canvas-pro");
  if (!node.isConnected) return null;
  return paint(node, {
    logging: false, x, y, width, height, backgroundColor,
    scale: Math.min(1.5, MAX_SIDE / Math.max(width, height)),
    imageTimeout: 600, signal: AbortSignal.timeout(1300),
    ignoreElements(el) {
      if (document.head.contains(el)) return !el.matches("head,style,link[rel=stylesheet]");
      if (!el.contains(node) && !node.contains(el)) return true;
      if (el.matches("input,textarea,select,iframe,object,embed,script,video,audio,[contenteditable=true],[data-visual-mark],.slide-ref")) return true;
      if (el instanceof HTMLImageElement && !/^(blob:|data:)/.test(el.src) && new URL(el.src, location.href).origin !== location.origin) return true;
      return false;
    },
    onclone(_, copy) {
      copy.style.width = bounds.width + "px";
      copy.style.height = bounds.height + "px";
      copy.style.flex = "none";
    },
  });
}

/** Return only a still of the same active view. A tab/slide change or a
 * failed renderer leaves the normal locator and selected text intact. */
export async function captureVisual(target: Target, detail = false): Promise<HTMLCanvasElement | null> {
  try {
    const { node, info, box, mark } = target;
    const rect = mark?.getBoundingClientRect();
    const canvas = info.pixels ? raster(target) : await render(target);
    if (!canvas || !node.isConnected || !node.closest(".layer.active") ||
        views.get(node)?.label !== info.label || (mark && !node.contains(mark))) return null;
    if (rect) {
      const sx = canvas.width / box.width, sy = canvas.height / box.height;
      if (detail) {
        const clip = visibleBox(mark!);
        if (!clip) return null;
        const part = document.createElement("canvas");
        part.width = Math.max(1, Math.round(clip.width * sx));
        part.height = Math.max(1, Math.round(clip.height * sy));
        part.getContext("2d")!.drawImage(canvas, (box.left - clip.left) * sx, (box.top - clip.top) * sy);
        return part;
      }
      const ctx = canvas.getContext("2d")!;
      ctx.resetTransform();
      for (const [color, width] of [["#fff", 5], ["#098350", 3]] as const) {
        ctx.strokeStyle = color;
        ctx.lineWidth = width;
        ctx.strokeRect((rect.left - box.left) * sx, (rect.top - box.top) * sy, rect.width * sx, rect.height * sy);
      }
    }
    return canvas;
  } catch {
    return null;
  }
}

/** Lazily resolve a visual reference before the destination chat changes
 * the layout. No screenshot work during selection or normal text quotes. */
export function visualReference(node: HTMLElement | null, region: boolean) {
  return async (): Promise<Blob | null> => {
    if (!node || !node.closest(".layer.active")) return null;
    const info = views.get(node);
    const box = visibleBox(node);
    const mark = region ? node.querySelector<HTMLElement>("[data-visual-mark]") : null;
    if (!info || !box || (region && !mark)) return null;
    const canvas = await captureVisual({ node, info, box, mark }, true);
    if (!canvas) return null;
    return new Promise(resolve => canvas.toBlob(resolve, "image/png"));
  };
}
