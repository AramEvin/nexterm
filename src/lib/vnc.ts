/**
 * VncController: owns the canvas of one VNC tab (like TerminalController
 * owns an xterm). Lives outside React so the picture survives re-renders and
 * tab switches.
 *
 * - Paints the binary frame batches Rust sends (see `src-tauri/src/vnc/frame.rs`).
 * - Turns keyboard and mouse events on the canvas into VNC input
 *   (X11 keysyms, pointer position in remote pixels + button mask) and sends
 *   them in batches, one IPC call in flight.
 */
import { vncInput, type RemoteInput } from "@/lib/ipc";

const OP_RESIZE = 1;
const OP_PIXELS = 2;
const OP_COPY = 3;
const OP_NAME = 4;

/** Keysyms of keys that aren't characters (`KeyboardEvent.key` → X11). */
const SPECIAL_KEYS: Record<string, number> = {
  Backspace: 0xff08,
  Tab: 0xff09,
  Enter: 0xff0d,
  Pause: 0xff13,
  ScrollLock: 0xff14,
  Escape: 0xff1b,
  Delete: 0xffff,
  Home: 0xff50,
  ArrowLeft: 0xff51,
  ArrowUp: 0xff52,
  ArrowRight: 0xff53,
  ArrowDown: 0xff54,
  PageUp: 0xff55,
  PageDown: 0xff56,
  End: 0xff57,
  PrintScreen: 0xff61,
  Insert: 0xff63,
  ContextMenu: 0xff67,
  NumLock: 0xff7f,
  CapsLock: 0xffe5,
  AltGraph: 0xfe03,
};

/** Modifiers differ left/right, so they go by `KeyboardEvent.code`. */
const MODIFIER_CODES: Record<string, number> = {
  ShiftLeft: 0xffe1,
  ShiftRight: 0xffe2,
  ControlLeft: 0xffe3,
  ControlRight: 0xffe4,
  AltLeft: 0xffe9,
  AltRight: 0xffea,
  MetaLeft: 0xffeb,
  MetaRight: 0xffec,
};

export const KEYSYM_CONTROL = 0xffe3;
export const KEYSYM_ALT = 0xffe9;
export const KEYSYM_DELETE = 0xffff;

/** X11 keysym for a key event, or `null` if it has none (dead keys, IME). */
export function keysymFor(e: Pick<KeyboardEvent, "key" | "code">): number | null {
  const modifier = MODIFIER_CODES[e.code];
  if (modifier !== undefined) return modifier;
  const special = SPECIAL_KEYS[e.key];
  if (special !== undefined) return special;
  if (/^F([1-9]|1[0-2])$/.test(e.key)) return 0xffbe + Number(e.key.slice(1)) - 1;
  // A single character (one code point); "Dead", "Unidentified", … have none.
  const cp = e.key.codePointAt(0);
  if (cp === undefined || e.key.length !== (cp > 0xffff ? 2 : 1) || cp < 0x20) return null;
  // Latin-1 keysyms equal the code point; everything else is 0x01000000 + U.
  return cp < 0x100 ? cp : 0x01000000 + cp;
}

/** VNC button mask from `MouseEvent.buttons` (left 1, middle 2, right 4). */
export function buttonMask(buttons: number): number {
  return (buttons & 1) | ((buttons & 4) >> 1) | ((buttons & 2) << 1);
}

export class VncController {
  readonly canvas: HTMLCanvasElement;
  private readonly ctx: CanvasRenderingContext2D | null;
  private sessionId: string | null = null;
  private disposed = false;
  private queue: RemoteInput[] = [];
  private sending = false;
  private pendingMove: { x: number; y: number } | null = null;
  private moveFrame = 0;
  private buttons = 0;
  /** Keys held down (by `code`), so the release sends the same keysym. */
  private readonly held = new Map<string, number>();
  /** Remote screen size. */
  width = 0;
  height = 0;
  name = "";
  /** Watch only: no keyboard or mouse input is sent. */
  viewOnly = false;
  /** Called after a resize or a new desktop name. */
  onChange: (() => void) | null = null;

  constructor() {
    this.canvas = document.createElement("canvas");
    this.canvas.tabIndex = 0;
    this.canvas.className = "nexterm-vnc-canvas outline-none";
    this.canvas.setAttribute("aria-label", "Remote desktop");
    this.ctx = this.canvas.getContext("2d", { alpha: false });
    this.canvas.addEventListener("keydown", this.onKeyDown);
    this.canvas.addEventListener("keyup", this.onKeyUp);
    this.canvas.addEventListener("blur", this.releaseAll);
    this.canvas.addEventListener("pointerdown", this.onPointer);
    this.canvas.addEventListener("pointerup", this.onPointer);
    this.canvas.addEventListener("pointermove", this.onPointer);
    this.canvas.addEventListener("wheel", this.onWheel, { passive: false });
    this.canvas.addEventListener("contextmenu", this.onContextMenu);
  }

  /** Put the canvas into `host` (the tab's view). */
  mount(host: HTMLElement): void {
    if (this.canvas.parentElement !== host) host.appendChild(this.canvas);
  }

  /** Call `fn` after a resize or a new desktop name; returns the unsubscribe. */
  subscribe(fn: () => void): () => void {
    this.onChange = fn;
    return () => {
      if (this.onChange === fn) this.onChange = null;
    };
  }

  /** Show the remote screen at `scale` (CSS size; the canvas keeps full resolution). */
  setScale(scale: number): void {
    this.canvas.style.width = `${String(Math.floor(this.width * scale))}px`;
    this.canvas.style.height = `${String(Math.floor(this.height * scale))}px`;
    this.canvas.style.cursor = this.viewOnly ? "default" : "crosshair";
    this.repaint();
  }

  /**
   * WebKitGTK doesn't redraw a canvas whose CSS size changed (or that was
   * hidden) until it's drawn on again: touch one pixel on the next frame.
   */
  repaint(): void {
    requestAnimationFrame(() => {
      if (!this.ctx || this.disposed || this.width === 0) return;
      this.ctx.putImageData(this.ctx.getImageData(0, 0, 1, 1), 0, 0);
    });
  }

  get attached(): boolean {
    return this.sessionId !== null;
  }

  attachSession(sessionId: string): void {
    this.sessionId = sessionId;
    this.queue = [];
  }

  detachSession(): void {
    this.releaseAll();
    this.sessionId = null;
    this.queue = [];
  }

  focus(): void {
    this.canvas.focus({ preventScroll: true });
  }

  /** Paint one frame batch from Rust. */
  apply(bytes: Uint8Array): void {
    if (this.disposed) return;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const u16 = (at: number) => view.getUint16(at, true);
    let i = 0;
    let changed = false;
    while (i < bytes.length) {
      const op = bytes[i];
      if (op === OP_RESIZE) {
        this.width = u16(i + 1);
        this.height = u16(i + 3);
        this.canvas.width = this.width;
        this.canvas.height = this.height;
        if (this.ctx) {
          this.ctx.fillStyle = "#000";
          this.ctx.fillRect(0, 0, this.width, this.height);
        }
        changed = true;
        i += 5;
      } else if (op === OP_PIXELS) {
        const x = u16(i + 1);
        const y = u16(i + 3);
        const w = u16(i + 5);
        const h = u16(i + 7);
        const start = i + 9;
        const end = start + w * h * 4;
        if (end > bytes.length) return; // malformed: stop painting this batch
        if (this.ctx && w > 0 && h > 0) {
          const pixels = new Uint8ClampedArray(
            bytes.buffer as ArrayBuffer, // IPC payloads are never shared buffers
            bytes.byteOffset + start,
            w * h * 4,
          );
          this.ctx.putImageData(new ImageData(pixels, w, h), x, y);
        }
        i = end;
      } else if (op === OP_COPY) {
        const [sx, sy, dx, dy, w, h] = [1, 3, 5, 7, 9, 11].map((o) => u16(i + o)) as [
          number,
          number,
          number,
          number,
          number,
          number,
        ];
        if (this.ctx && w > 0 && h > 0) this.ctx.drawImage(this.canvas, sx, sy, w, h, dx, dy, w, h);
        i += 13;
      } else if (op === OP_NAME) {
        const len = u16(i + 1);
        this.name = new TextDecoder().decode(bytes.subarray(i + 3, i + 3 + len));
        changed = true;
        i += 3 + len;
      } else {
        return; // unknown op: ignore the rest
      }
    }
    if (changed) this.onChange?.();
  }

  /** Send Ctrl+Alt+Del (the keys can't be pressed into the window). */
  ctrlAltDel(): void {
    this.send([
      { kind: "key", keysym: KEYSYM_CONTROL, down: true },
      { kind: "key", keysym: KEYSYM_ALT, down: true },
      { kind: "key", keysym: KEYSYM_DELETE, down: true },
      { kind: "key", keysym: KEYSYM_DELETE, down: false },
      { kind: "key", keysym: KEYSYM_ALT, down: false },
      { kind: "key", keysym: KEYSYM_CONTROL, down: false },
    ]);
    this.focus();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.sessionId = null;
    cancelAnimationFrame(this.moveFrame);
    this.canvas.removeEventListener("keydown", this.onKeyDown);
    this.canvas.removeEventListener("keyup", this.onKeyUp);
    this.canvas.removeEventListener("blur", this.releaseAll);
    this.canvas.removeEventListener("pointerdown", this.onPointer);
    this.canvas.removeEventListener("pointerup", this.onPointer);
    this.canvas.removeEventListener("pointermove", this.onPointer);
    this.canvas.removeEventListener("wheel", this.onWheel);
    this.canvas.removeEventListener("contextmenu", this.onContextMenu);
    this.canvas.remove();
    this.onChange = null;
  }

  private canInput(): boolean {
    return this.sessionId !== null && !this.viewOnly && this.width > 0;
  }

  private send(events: RemoteInput[]): void {
    if (!this.canInput()) return;
    this.queue.push(...events);
    if (!this.sending) void this.flush();
  }

  private async flush(): Promise<void> {
    this.sending = true;
    try {
      while (this.queue.length > 0 && this.sessionId) {
        const batch = this.queue.splice(0, 256);
        await vncInput(this.sessionId, batch);
      }
    } catch {
      this.queue = []; // session closed; the status channel says why
    } finally {
      this.sending = false;
    }
  }

  /** Canvas pixel under the pointer (the canvas may be scaled by CSS). */
  private remotePoint(e: MouseEvent): { x: number; y: number } {
    const rect = this.canvas.getBoundingClientRect();
    const sx = rect.width > 0 ? this.width / rect.width : 1;
    const sy = rect.height > 0 ? this.height / rect.height : 1;
    const clamp = (v: number, max: number) => Math.max(0, Math.min(max - 1, Math.floor(v)));
    return {
      x: clamp((e.clientX - rect.left) * sx, this.width),
      y: clamp((e.clientY - rect.top) * sy, this.height),
    };
  }

  private readonly onKeyDown = (e: KeyboardEvent) => {
    if (!this.canInput() || e.isComposing) return;
    // Leave NexTerm's own tab shortcuts (Ctrl+Shift+…) to the app.
    if (e.ctrlKey && e.shiftKey && /^Key[TWD]$/.test(e.code)) return;
    const keysym = keysymFor(e);
    e.preventDefault();
    e.stopPropagation();
    if (keysym === null) return;
    this.held.set(e.code || e.key, keysym);
    this.send([{ kind: "key", keysym, down: true }]);
  };

  private readonly onKeyUp = (e: KeyboardEvent) => {
    if (!this.canInput()) return;
    const id = e.code || e.key;
    const keysym = this.held.get(id) ?? keysymFor(e);
    this.held.delete(id);
    e.preventDefault();
    e.stopPropagation();
    if (keysym !== null) this.send([{ kind: "key", keysym, down: false }]);
  };

  /** Focus left the canvas: release what's held so nothing sticks remotely. */
  private readonly releaseAll = () => {
    const keys = [...this.held.values()];
    this.held.clear();
    const events: RemoteInput[] = keys.map((keysym) => ({ kind: "key", keysym, down: false }));
    if (this.buttons !== 0 && this.width > 0) {
      this.buttons = 0;
      events.push({ kind: "pointer", x: 0, y: 0, buttons: 0 });
    }
    if (events.length > 0) this.send(events);
  };

  private readonly onPointer = (e: PointerEvent) => {
    if (!this.canInput()) return;
    if (e.type === "pointerdown") {
      this.focus();
      this.canvas.setPointerCapture(e.pointerId);
    }
    const point = this.remotePoint(e);
    const buttons = buttonMask(e.buttons);
    if (e.type === "pointermove" && buttons === this.buttons) {
      // Plain moves: at most one per animation frame.
      this.pendingMove = point;
      if (!this.moveFrame) {
        this.moveFrame = requestAnimationFrame(() => {
          this.moveFrame = 0;
          const p = this.pendingMove;
          this.pendingMove = null;
          if (p) this.send([{ kind: "pointer", ...p, buttons: this.buttons }]);
        });
      }
      return;
    }
    e.preventDefault();
    this.buttons = buttons;
    this.send([{ kind: "pointer", ...point, buttons }]);
  };

  private readonly onWheel = (e: WheelEvent) => {
    if (!this.canInput()) return;
    e.preventDefault();
    if (e.deltaY === 0) return;
    const point = this.remotePoint(e);
    const wheel = e.deltaY < 0 ? 8 : 16; // button 4 up, 5 down
    this.send([
      { kind: "pointer", ...point, buttons: this.buttons | wheel },
      { kind: "pointer", ...point, buttons: this.buttons },
    ]);
  };

  private readonly onContextMenu = (e: MouseEvent) => {
    e.preventDefault(); // right button goes to the remote desktop
  };
}
