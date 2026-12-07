import { describe, expect, it } from "vitest";

import { buttonMask, keysymFor } from "@/lib/vnc";

describe("keysymFor", () => {
  it("maps printable characters to Latin-1 or Unicode keysyms", () => {
    expect(keysymFor({ key: "a", code: "KeyA" })).toBe(0x61);
    expect(keysymFor({ key: "A", code: "KeyA" })).toBe(0x41);
    expect(keysymFor({ key: " ", code: "Space" })).toBe(0x20);
    expect(keysymFor({ key: "é", code: "Quote" })).toBe(0xe9);
    expect(keysymFor({ key: "Ա", code: "KeyA" })).toBe(0x01000531); // Armenian capital Ayb
    expect(keysymFor({ key: "😀", code: "" })).toBe(0x0101f600);
  });

  it("maps special and function keys", () => {
    expect(keysymFor({ key: "Enter", code: "Enter" })).toBe(0xff0d);
    expect(keysymFor({ key: "Backspace", code: "Backspace" })).toBe(0xff08);
    expect(keysymFor({ key: "ArrowLeft", code: "ArrowLeft" })).toBe(0xff51);
    expect(keysymFor({ key: "Delete", code: "Delete" })).toBe(0xffff);
    expect(keysymFor({ key: "F1", code: "F1" })).toBe(0xffbe);
    expect(keysymFor({ key: "F12", code: "F12" })).toBe(0xffc9);
  });

  it("tells left and right modifiers apart", () => {
    expect(keysymFor({ key: "Shift", code: "ShiftLeft" })).toBe(0xffe1);
    expect(keysymFor({ key: "Shift", code: "ShiftRight" })).toBe(0xffe2);
    expect(keysymFor({ key: "Control", code: "ControlLeft" })).toBe(0xffe3);
    expect(keysymFor({ key: "Alt", code: "AltLeft" })).toBe(0xffe9);
    expect(keysymFor({ key: "Meta", code: "MetaLeft" })).toBe(0xffeb);
  });

  it("has nothing for dead keys and IME placeholders", () => {
    expect(keysymFor({ key: "Dead", code: "BracketLeft" })).toBeNull();
    expect(keysymFor({ key: "Unidentified", code: "" })).toBeNull();
    expect(keysymFor({ key: "Process", code: "KeyA" })).toBeNull();
  });
});

describe("buttonMask", () => {
  it("reorders browser buttons (left, right, middle) to VNC (left, middle, right)", () => {
    expect(buttonMask(0)).toBe(0);
    expect(buttonMask(1)).toBe(1); // left
    expect(buttonMask(2)).toBe(4); // right
    expect(buttonMask(4)).toBe(2); // middle
    expect(buttonMask(1 | 2)).toBe(5);
  });
});
