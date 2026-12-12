import type { AssistantSnapshot } from "./assistantState.svelte";
import { composeContext, type AssistantContext } from "./context";

// Only existing image and PDF preview pixels. Never capture another window,
// an inactive pane, a browser frame or the user's desktop.
function preview(): HTMLCanvasElement | null {
  const layer = document.querySelector(".pane.focused .layer.active");
  const image = layer?.querySelector<HTMLImageElement>(".viewport > img[alt]");
  const viewport = image?.parentElement ?? layer?.querySelector(".pdf-scroll");
  if (!viewport) return null;
  const box = viewport.getBoundingClientRect();
  if (!box.width || !box.height || !viewport.getClientRects().length) return null;
  const { canvas, ctx, scale } = surface(box.width, box.height);
  const sources = image ? [image] : viewport.querySelectorAll<HTMLCanvasElement>("canvas.pdf-canvas");
  let drawn = false;
  for (const source of sources) {
    const r = source.getBoundingClientRect();
    if (!r.width || !r.height || r.bottom <= box.top || r.top >= box.bottom || r.right <= box.left || r.left >= box.right) continue;
    ctx.drawImage(source, (r.left - box.left) * scale, (r.top - box.top) * scale, r.width * scale, r.height * scale);
    drawn = true;
  }
  return drawn ? canvas : null;
}

function surface(width: number, height: number) {
  const scale = Math.min(1, 1440 / Math.max(width, height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(width * scale));
  canvas.height = Math.max(1, Math.round(height * scale));
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  return { canvas, ctx, scale };
}

async function crop(blob: Blob): Promise<HTMLCanvasElement> {
  const image = await createImageBitmap(blob);
  try {
    const { canvas, ctx } = surface(image.width, image.height);
    ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
    return canvas;
  } finally {
    image.close();
  }
}

/** Keep the selection ahead of long tab lists, including the end marker. */
export function viewText(ctx: AssistantContext, attached = false): string {
  const selection = ctx.selection?.image && !attached
    ? { ...ctx.selection, image: false, where: ctx.selection.where + " (region available via workspace_status)" }
    : ctx.selection;
  const data = {
    ...ctx, selection,
    open: ctx.open.slice(0, 12).map(t => t.length > 120 ? "…" + t.slice(-119) : t),
    agents: ctx.agents.slice(0, 12).map(a => ({ ...a, name: a.name.slice(0, 80) })),
  };
  for (const limit of [12, 6, 3, 1, 0]) {
    const block = composeContext({ ...data, open: data.open.slice(0, limit), agents: data.agents.slice(0, limit) });
    if (block.length <= 3800) return block || "No view selected.";
  }
  return composeContext({ ...data, open: [], agents: [] }).slice(0, 3800);
}

export async function voiceView(snapshot: AssistantSnapshot, include: boolean) {
  let jpeg: string | null = null;
  try {
    const canvas = snapshot.image ? await crop(snapshot.image) : include && snapshot.focus?.kind === "file" ? preview() : null;
    if (canvas) {
      for (const quality of [0.85, 0.55]) {
        const url = canvas.toDataURL("image/jpeg", quality);
        if (url.startsWith("data:image/jpeg;base64,") && url.length < 950000) {
          jpeg = url.slice(url.indexOf(",") + 1);
          break;
        }
      }
    }
  } catch {
    // A tainted or unloaded preview still has a name and locator.
  }
  let context = viewText(snapshot.ctx, !!jpeg);
  if (jpeg && !snapshot.image) context += "\nAttached: visible preview.";
  if (!jpeg && (snapshot.image || include)) context += "\nPreview unavailable.";
  return { context, jpeg };
}
