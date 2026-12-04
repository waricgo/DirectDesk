import { screen } from 'electron';
import koffi from 'koffi';
import { getSelectedDisplay } from './screenCapture';

const INPUT_MOUSE = 0;
const INPUT_KEYBOARD = 1;

const MOUSEEVENTF_MOVE = 0x0001;
const MOUSEEVENTF_LEFTDOWN = 0x0002;
const MOUSEEVENTF_LEFTUP = 0x0004;
const MOUSEEVENTF_RIGHTDOWN = 0x0008;
const MOUSEEVENTF_RIGHTUP = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN = 0x0020;
const MOUSEEVENTF_MIDDLEUP = 0x0040;
const MOUSEEVENTF_WHEEL = 0x0800;
const MOUSEEVENTF_HWHEEL = 0x01000;
const MOUSEEVENTF_VIRTUALDESK = 0x4000;
const MOUSEEVENTF_ABSOLUTE = 0x8000;

const KEYEVENTF_EXTENDEDKEY = 0x0001;
const KEYEVENTF_KEYUP = 0x0002;
const KEYEVENTF_UNICODE = 0x0004;

const SM_XVIRTUALSCREEN = 76;
const SM_YVIRTUALSCREEN = 77;
const SM_CXVIRTUALSCREEN = 78;
const SM_CYVIRTUALSCREEN = 79;

const MOUSEINPUT = koffi.struct('MOUSEINPUT', {
  dx: 'long',
  dy: 'long',
  mouseData: 'uint32',
  dwFlags: 'uint32',
  time: 'uint32',
  dwExtraInfo: 'uintptr_t',
});

const KEYBDINPUT = koffi.struct('KEYBDINPUT', {
  wVk: 'uint16',
  wScan: 'uint16',
  dwFlags: 'uint32',
  time: 'uint32',
  dwExtraInfo: 'uintptr_t',
});

const HARDWAREINPUT = koffi.struct('HARDWAREINPUT', {
  uMsg: 'uint32',
  wParamL: 'uint16',
  wParamH: 'uint16',
});

const INPUT_UNION = koffi.union('INPUT_UNION', {
  mi: MOUSEINPUT,
  ki: KEYBDINPUT,
  hi: HARDWAREINPUT,
});

const INPUT = koffi.struct('INPUT', {
  type: 'uint32',
  u: INPUT_UNION,
});

let user32: koffi.IKoffiLib | null = null;
let SendInputFn: ((cInputs: number, pInputs: unknown[], cbSize: number) => number) | null = null;
let GetSystemMetricsFn: ((nIndex: number) => number) | null = null;

function ensureWin32() {
  if (process.platform !== 'win32') return false;
  if (!user32) {
    user32 = koffi.load('user32.dll');
    SendInputFn = user32.func('uint32 __stdcall SendInput(uint32 cInputs, INPUT *pInputs, int cbSize)');
    GetSystemMetricsFn = user32.func('int __stdcall GetSystemMetrics(int nIndex)');
  }
  return true;
}

const INPUT_SIZE = koffi.sizeof(INPUT);

let sessionAuthorized = false;

export function setControlAuthorized(authorized: boolean): void {
  sessionAuthorized = authorized;
}

export function isControlAuthorized(): boolean {
  return sessionAuthorized;
}

function normToVirtualCoords(xNorm: number, yNorm: number): { vx: number; vy: number } {
  const clampedX = Math.max(0, Math.min(1, xNorm));
  const clampedY = Math.max(0, Math.min(1, yNorm));

  const display = getSelectedDisplay();
  const physicalBounds = screen.dipToScreenRect(null, display.bounds);

  const vLeft = GetSystemMetricsFn ? GetSystemMetricsFn(SM_XVIRTUALSCREEN) : 0;
  const vTop = GetSystemMetricsFn ? GetSystemMetricsFn(SM_YVIRTUALSCREEN) : 0;
  const vWidth = Math.max(1, GetSystemMetricsFn ? GetSystemMetricsFn(SM_CXVIRTUALSCREEN) : physicalBounds.width);
  const vHeight = Math.max(1, GetSystemMetricsFn ? GetSystemMetricsFn(SM_CYVIRTUALSCREEN) : physicalBounds.height);

  const targetX = physicalBounds.x + clampedX * Math.max(1, physicalBounds.width - 1);
  const targetY = physicalBounds.y + clampedY * Math.max(1, physicalBounds.height - 1);

  const vx = Math.round(((targetX - vLeft) * 65535) / Math.max(1, vWidth - 1));
  const vy = Math.round(((targetY - vTop) * 65535) / Math.max(1, vHeight - 1));
  return {
    vx: Math.max(0, Math.min(65535, vx)),
    vy: Math.max(0, Math.min(65535, vy)),
  };
}

export function injectMouseMove(xNorm: number, yNorm: number): void {
  if (!sessionAuthorized || !ensureWin32() || !SendInputFn) return;
  const { vx, vy } = normToVirtualCoords(xNorm, yNorm);
  SendInputFn(
    1,
    [
      {
        type: INPUT_MOUSE,
        u: {
          mi: {
            dx: vx,
            dy: vy,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dwExtraInfo: 0,
          },
        },
      },
    ],
    INPUT_SIZE,
  );
}

export function injectMouseButton(
  button: 'left' | 'right' | 'middle',
  down: boolean,
  xNorm: number,
  yNorm: number,
): void {
  if (!sessionAuthorized || !ensureWin32() || !SendInputFn) return;
  const { vx, vy } = normToVirtualCoords(xNorm, yNorm);
  let flag = 0;
  if (button === 'left') flag = down ? MOUSEEVENTF_LEFTDOWN : MOUSEEVENTF_LEFTUP;
  else if (button === 'right') flag = down ? MOUSEEVENTF_RIGHTDOWN : MOUSEEVENTF_RIGHTUP;
  else flag = down ? MOUSEEVENTF_MIDDLEDOWN : MOUSEEVENTF_MIDDLEUP;

  SendInputFn(
    1,
    [
      {
        type: INPUT_MOUSE,
        u: {
          mi: {
            dx: vx,
            dy: vy,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | flag,
            time: 0,
            dwExtraInfo: 0,
          },
        },
      },
    ],
    INPUT_SIZE,
  );
}

export function injectMouseWheel(deltaX: number, deltaY: number): void {
  if (!sessionAuthorized || !ensureWin32() || !SendInputFn) return;
  const inputs: unknown[] = [];
  if (deltaY !== 0) {
    const amount = Math.round(-Math.sign(deltaY) * Math.min(360, Math.max(60, Math.abs(deltaY))));
    inputs.push({
      type: INPUT_MOUSE,
      u: {
        mi: {
          dx: 0,
          dy: 0,
          mouseData: amount >>> 0,
          dwFlags: MOUSEEVENTF_WHEEL,
          time: 0,
          dwExtraInfo: 0,
        },
      },
    });
  }
  if (deltaX !== 0) {
    const amount = Math.round(Math.sign(deltaX) * Math.min(360, Math.max(60, Math.abs(deltaX))));
    inputs.push({
      type: INPUT_MOUSE,
      u: {
        mi: {
          dx: 0,
          dy: 0,
          mouseData: amount >>> 0,
          dwFlags: MOUSEEVENTF_HWHEEL,
          time: 0,
          dwExtraInfo: 0,
        },
      },
    });
  }
  if (inputs.length > 0) {
    SendInputFn(inputs.length, inputs, INPUT_SIZE);
  }
}

const CODE_TO_VK: Record<string, { vk: number; extended?: boolean }> = {
  Backspace: { vk: 0x08 },
  Tab: { vk: 0x09 },
  Enter: { vk: 0x0d },
  NumpadEnter: { vk: 0x0d, extended: true },
  ShiftLeft: { vk: 0x10 },
  ShiftRight: { vk: 0x10 },
  ControlLeft: { vk: 0x11 },
  ControlRight: { vk: 0x11, extended: true },
  AltLeft: { vk: 0x12 },
  AltRight: { vk: 0x12, extended: true },
  Pause: { vk: 0x13 },
  CapsLock: { vk: 0x14 },
  Escape: { vk: 0x1b },
  Space: { vk: 0x20 },
  PageUp: { vk: 0x21, extended: true },
  PageDown: { vk: 0x22, extended: true },
  End: { vk: 0x23, extended: true },
  Home: { vk: 0x24, extended: true },
  ArrowLeft: { vk: 0x25, extended: true },
  ArrowUp: { vk: 0x26, extended: true },
  ArrowRight: { vk: 0x27, extended: true },
  ArrowDown: { vk: 0x28, extended: true },
  PrintScreen: { vk: 0x2c, extended: true },
  Insert: { vk: 0x2d, extended: true },
  Delete: { vk: 0x2e, extended: true },
  MetaLeft: { vk: 0x5b, extended: true },
  MetaRight: { vk: 0x5c, extended: true },
  ContextMenu: { vk: 0x5d, extended: true },
  F1: { vk: 0x70 },
  F2: { vk: 0x71 },
  F3: { vk: 0x72 },
  F4: { vk: 0x73 },
  F5: { vk: 0x74 },
  F6: { vk: 0x75 },
  F7: { vk: 0x76 },
  F8: { vk: 0x77 },
  F9: { vk: 0x78 },
  F10: { vk: 0x79 },
  F11: { vk: 0x7a },
  F12: { vk: 0x7b },
  Semicolon: { vk: 0xba },
  Equal: { vk: 0xbb },
  Comma: { vk: 0xbc },
  Minus: { vk: 0xbd },
  Period: { vk: 0xbe },
  Slash: { vk: 0xbf },
  Backquote: { vk: 0xc0 },
  BracketLeft: { vk: 0xdb },
  Backslash: { vk: 0xdc },
  BracketRight: { vk: 0xdd },
  Quote: { vk: 0xde },
};

function resolveVk(code: string): { vk: number; extended?: boolean } | null {
  if (CODE_TO_VK[code]) return CODE_TO_VK[code];
  if (code.startsWith('Key') && code.length === 4) {
    return { vk: code.charCodeAt(3) };
  }
  if (code.startsWith('Digit') && code.length === 6) {
    return { vk: code.charCodeAt(5) };
  }
  return null;
}

export function injectKeyEvent(
  code: string,
  key: string,
  down: boolean,
  modifiers?: { ctrl?: boolean; alt?: boolean; meta?: boolean },
): void {
  if (!sessionAuthorized || !ensureWin32() || !SendInputFn) return;

  // For regular printable characters without Ctrl/Alt/Win modifiers, use Unicode injection
  // so Cyrillic/Latin layouts on client and host never mismatch.
  const hasShortcutMod = Boolean(modifiers?.ctrl || modifiers?.alt || modifiers?.meta);
  if (!hasShortcutMod && key.length === 1) {
    if (!down) return;
    const codeUnit = key.charCodeAt(0);
    SendInputFn(
      2,
      [
        {
          type: INPUT_KEYBOARD,
          u: { ki: { wVk: 0, wScan: codeUnit, dwFlags: KEYEVENTF_UNICODE, time: 0, dwExtraInfo: 0 } },
        },
        {
          type: INPUT_KEYBOARD,
          u: {
            ki: {
              wVk: 0,
              wScan: codeUnit,
              dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
              time: 0,
              dwExtraInfo: 0,
            },
          },
        },
      ],
      INPUT_SIZE,
    );
    return;
  }

  const mapped = resolveVk(code);
  if (!mapped) return;
  let flags = mapped.extended ? KEYEVENTF_EXTENDEDKEY : 0;
  if (!down) flags |= KEYEVENTF_KEYUP;

  SendInputFn(
    1,
    [
      {
        type: INPUT_KEYBOARD,
        u: { ki: { wVk: mapped.vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
      },
    ],
    INPUT_SIZE,
  );
}

export function injectText(text: string): void {
  if (!sessionAuthorized || !ensureWin32() || !SendInputFn || !text) return;
  const inputs: unknown[] = [];
  for (let i = 0; i < text.length; i++) {
    const codeUnit = text.charCodeAt(i);
    inputs.push({
      type: INPUT_KEYBOARD,
      u: { ki: { wVk: 0, wScan: codeUnit, dwFlags: KEYEVENTF_UNICODE, time: 0, dwExtraInfo: 0 } },
    });
    inputs.push({
      type: INPUT_KEYBOARD,
      u: {
        ki: {
          wVk: 0,
          wScan: codeUnit,
          dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
          time: 0,
          dwExtraInfo: 0,
        },
      },
    });
  }
  SendInputFn(inputs.length, inputs, INPUT_SIZE);
}
