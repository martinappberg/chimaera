/**
 * The rail peek: in focus mode, hovering or pressing the strip's workspace
 * name shows the real rail over the stage, without leaving focus mode. It
 * goes away when the mouse leaves, on Escape, on an outside press, or when
 * something is picked from it.
 *
 * This is the open/close state machine only. App owns the elements and lends
 * what it alone can read (`RailPeekHost`); the rail is drawn out of flow while
 * `open`, so nothing here can move the layout.
 */

/** Hover intent: a pointer crossing the name on its way elsewhere opens nothing. */
export const PEEK_OPEN_MS = 140;
/** Grace after the pointer leaves: long enough to cross from the name to the
 *  rail, and for the browser to settle `:hover` once a menu over the rail closes. */
export const PEEK_CLOSE_MS = 240;

export interface RailPeekHost {
  /** There is a rail to peek: focus mode in a workspace window. */
  available(): boolean;
  /** The pointer is over the rail or the name, as the browser sees it now.
   *  The enter/leave events miss a pointer that was already there when a
   *  menu drawn over the rail closed. */
  hovered(): boolean;
  /** Something opened from the rail still needs it: a menu, the launcher,
   *  an inline rename. */
  held(): boolean;
  /** The peek is about to close, by whichever path (a pick, Escape, the
   *  leave timer): the rail goes inert next, so focus inside it must be
   *  moved now. Not called when the rail is docked instead. */
  onClose?(): void;
  /** Test seam. */
  env?: {
    setTimeout(fn: () => void, ms: number): unknown;
    clearTimeout(handle: unknown): void;
  };
}

export class RailPeek {
  open = $state(false);
  /** Opened since the rail was last docked. The collapsed rail eases its
   *  width shut when focus mode starts; after a peek that ease would run in
   *  flow and push the stage, so styles drop it while this is set. */
  used = $state(false);

  /** The pointer is over the name, and over the rail, by enter/leave. Two
   *  flags: crossing from one to the other must not depend on which of the
   *  two events lands first. */
  #onTrigger = false;
  #inRail = false;
  #openTimer: unknown = null;
  #closeTimer: unknown = null;
  readonly #host: RailPeekHost;
  readonly #setTimeout: (fn: () => void, ms: number) => unknown;
  readonly #clearTimeout: (handle: unknown) => void;

  constructor(host: RailPeekHost) {
    this.#host = host;
    this.#setTimeout = host.env?.setTimeout ?? ((fn, ms) => setTimeout(fn, ms));
    this.#clearTimeout =
      host.env?.clearTimeout ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  }

  /** The pointer came over the name. Only a mouse hovers: a touch or pen
   *  press opens through `show`. */
  triggerEnter(pointerType: string): void {
    if (!this.#host.available()) return;
    this.#onTrigger = true;
    this.#cancelClose();
    if (this.open || pointerType !== "mouse" || this.#openTimer !== null) return;
    this.#openTimer = this.#setTimeout(() => {
      this.#openTimer = null;
      if (this.#onTrigger) this.show();
    }, PEEK_OPEN_MS);
  }

  /** Only a mouse leaves: a touch "leaves" at every lift, and a tap that
   *  picked nothing (a fold, a folder) must not close the peek. Touch closes
   *  it with a pick or a press outside. */
  triggerLeave(pointerType: string): void {
    this.#onTrigger = false;
    this.#cancelOpen();
    if (pointerType === "mouse") this.#armClose();
  }

  railEnter(): void {
    if (!this.open) return;
    this.#inRail = true;
    this.#cancelClose();
  }

  railLeave(pointerType: string): void {
    this.#inRail = false;
    if (pointerType === "mouse") this.#armClose();
  }

  /** Open now: a press on the name, or the hover's delay ran out. */
  show(): void {
    if (!this.#host.available()) return;
    this.#cancelOpen();
    this.#cancelClose();
    this.open = true;
    this.used = true;
  }

  /** Close now: a pick, Escape, a press outside. */
  close(): void {
    if (this.open) this.#host.onClose?.();
    this.#end();
  }

  /** A hold ended, or focus left the rail: close unless the pointer is
   *  there. The leave timer finds an ended hold by itself; this is the
   *  prompt path, and the only one for a peek the pointer never entered. */
  settle(): void {
    if (!this.#inside()) this.#armClose();
  }

  /** The rail was docked again, or the window lost its rail. */
  reset(): void {
    this.#end();
    this.used = false;
  }

  #end(): void {
    this.#cancelOpen();
    this.#cancelClose();
    this.#onTrigger = false;
    this.#inRail = false;
    this.open = false;
  }

  #inside(): boolean {
    return this.#onTrigger || this.#inRail;
  }

  #armClose(): void {
    if (!this.open) return;
    this.#cancelClose();
    this.#closeTimer = this.#setTimeout(() => {
      this.#closeTimer = null;
      if (!this.open || this.#inside() || this.#host.hovered()) return;
      // Held: ask again. Not every hold can announce its end (a dialog
      // closes without a signal App could forward to `settle`), and a peek
      // that waited for one would stay open with the pointer gone. Bounded:
      // it only runs while the peek is open and something holds it.
      if (this.#host.held()) {
        this.#armClose();
        return;
      }
      this.close();
    }, PEEK_CLOSE_MS);
  }

  #cancelOpen(): void {
    if (this.#openTimer === null) return;
    this.#clearTimeout(this.#openTimer);
    this.#openTimer = null;
  }

  #cancelClose(): void {
    if (this.#closeTimer === null) return;
    this.#clearTimeout(this.#closeTimer);
    this.#closeTimer = null;
  }
}
