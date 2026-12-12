import type { AssistantSnapshot } from "./assistantState.svelte";
import { composeContext, type AssistantContext } from "./context";
import { captureVisual, focusedVisual } from "../shared/visualView";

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
  const target = focusedVisual();
  const marked = !!target?.mark && !!snapshot.region && !!snapshot.ctx.selection;
  let overview = false;
  try {
    // A selection-only request must never fall back to the surrounding view.
    let canvas: HTMLCanvasElement | null = null;
    if (target && include && (!snapshot.image || marked)) {
      canvas = await captureVisual(marked ? target : { ...target, mark: null });
      overview = !!canvas;
    } else if (target && marked && !snapshot.image) {
      canvas = await captureVisual(target, true);
    }
    if (canvas && focusedVisual()?.node !== target?.node) return { context: "Window unavailable.", jpeg: null };
    if (!canvas && snapshot.image) canvas = await crop(snapshot.image);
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
  let context = viewText(withVisualLabel(snapshot.ctx, target?.info.label), !!jpeg);
  if (jpeg && overview) context += marked ? "\nVisible preview, selection outlined in green." : "\nVisible preview attached.";
  if (jpeg && !overview && !snapshot.ctx.selection?.image) context += "\nSelected region attached.";
  if (!jpeg && (snapshot.image || include || marked)) context += "\nPreview unavailable.";
  return { context, jpeg };
}

export function withVisualLabel(ctx: AssistantContext, label: string | undefined): AssistantContext {
  if (!label || !ctx.focused) return ctx;
  return { ...ctx, focused: `${ctx.focused} (${label.slice(0, 100)})` };
}
