import { app, BrowserWindow, clipboard, dialog, globalShortcut, ipcMain, screen } from 'electron';
import fs from 'fs';
import os from 'os';
import path from 'path';
import { DEFAULT_RELAYS } from '../../../protocol/messages';
import { generateDeviceId } from '../shared/crypto';
import {
  injectKeyEvent,
  injectMouseButton,
  injectMouseMove,
  injectMouseWheel,
  injectText,
  setControlAuthorized,
} from './desktopControl';
import {
  getAvailableScreens,
  registerDisplayMediaHandler,
  setSelectedDisplayId,
} from './screenCapture';
import { checkForUpdates, downloadAndInstallUpdate } from './updater';
import { UpdateCandidate } from '../shared/semver';

let mainWindow: BrowserWindow | null = null;
let savedNormalBounds: Electron.Rectangle | null = null;
let savedWasMaximized = false;
let isSpanned = false;

function computeSpanBounds(displays: Electron.Display[]): Electron.Rectangle {
  const minX = Math.min(...displays.map((d) => d.workArea.x));
  const maxX = Math.max(...displays.map((d) => d.workArea.x + d.workArea.width));
  const overlapTop = Math.max(...displays.map((d) => d.workArea.y));
  const overlapBottom = Math.min(...displays.map((d) => d.workArea.y + d.workArea.height));

  if (overlapBottom - overlapTop >= 480) {
    return {
      x: minX,
      y: overlapTop,
      width: maxX - minX,
      height: overlapBottom - overlapTop,
    };
  }

  const minY = Math.min(...displays.map((d) => d.workArea.y));
  const maxY = Math.max(...displays.map((d) => d.workArea.y + d.workArea.height));
  return {
    x: minX,
    y: minY,
    width: maxX - minX,
    height: maxY - minY,
  };
}

function getConfigPath(): string {
  return path.join(app.getPath('userData'), 'directdesk-config.json');
}

function readConfigFile(): Record<string, unknown> {
  const p = getConfigPath();
  if (fs.existsSync(p)) {
    try {
      return JSON.parse(fs.readFileSync(p, 'utf-8')) as Record<string, unknown>;
    } catch {
      // ignore corrupt file and recreate defaults
    }
  }
  const initial = {
    deviceId: generateDeviceId(),
    deviceName: os.hostname() || 'Windows-PC',
    identity: null,
    passwordRecord: null,
    trustedPeers: [],
    contacts: [],
    relays: [...DEFAULT_RELAYS],
    turnConfig: null,
  };
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, JSON.stringify(initial, null, 2), 'utf-8');
  return initial;
}

function writeConfigFile(next: Record<string, unknown>): void {
  const p = getConfigPath();
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, JSON.stringify(next, null, 2), 'utf-8');
}

function createWindow() {
  mainWindow = new BrowserWindow({
    width: 1180,
    height: 780,
    minWidth: 900,
    minHeight: 620,
    backgroundColor: '#0b101b',
    title: 'DirectDesk — P2P Удалённый доступ',
    icon: path.join(app.getAppPath(), 'build/icon.ico'),
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
    },
  });

  if (process.env.VITE_DEV_SERVER_URL) {
    mainWindow.loadURL(process.env.VITE_DEV_SERVER_URL);
  } else {
    mainWindow.loadFile(path.join(app.getAppPath(), 'dist/index.html'));
  }

  mainWindow.on('closed', () => {
    setControlAuthorized(false);
    isSpanned = false;
    savedNormalBounds = null;
    savedWasMaximized = false;
    mainWindow = null;
  });
}

app.whenReady().then(() => {
  registerDisplayMediaHandler();
  createWindow();

  // Emergency disconnect shortcut on host PC: Ctrl+Alt+Shift+Esc
  globalShortcut.register('Control+Alt+Shift+Escape', () => {
    setControlAuthorized(false);
    mainWindow?.webContents.send('session:emergency-stop');
  });

  ipcMain.handle('config:load', () => readConfigFile());
  ipcMain.handle('config:save', (_e, patch: Record<string, unknown>) => {
    const current = readConfigFile();
    const updated = { ...current, ...patch };
    writeConfigFile(updated);
    return updated;
  });

  ipcMain.handle('screen:list', () => getAvailableScreens());
  ipcMain.handle('screen:select', (_e, screenId: string) => {
    setSelectedDisplayId(screenId);
    return true;
  });

  ipcMain.handle('control:authorize', (_e, authorized: boolean) => {
    setControlAuthorized(Boolean(authorized));
    return true;
  });

  ipcMain.on('control:inject', (_e, packet: Record<string, unknown>) => {
    const type = packet.type;
    if (type === 'mouse_move') {
      injectMouseMove(Number(packet.xNorm ?? 0), Number(packet.yNorm ?? 0));
    } else if (type === 'mouse_button') {
      injectMouseButton(
        (packet.button as 'left' | 'right' | 'middle') ?? 'left',
        Boolean(packet.down),
        Number(packet.xNorm ?? 0),
        Number(packet.yNorm ?? 0),
      );
    } else if (type === 'mouse_wheel') {
      injectMouseWheel(Number(packet.deltaX ?? 0), Number(packet.deltaY ?? 0));
    } else if (type === 'key_event') {
      injectKeyEvent(
        String(packet.code ?? ''),
        String(packet.key ?? ''),
        Boolean(packet.down),
        {
          ctrl: Boolean(packet.ctrl),
          alt: Boolean(packet.alt),
          meta: Boolean(packet.meta),
        },
      );
    } else if (type === 'text_input') {
      injectText(String(packet.text ?? ''));
    }
  });

  ipcMain.handle('clipboard:read', () => clipboard.readText());
  ipcMain.handle('clipboard:write', (_e, text: string) => {
    clipboard.writeText(String(text ?? ''));
  });

  ipcMain.handle('file:pick', async () => {
    if (!mainWindow) return null;
    const res = await dialog.showOpenDialog(mainWindow, {
      title: 'Выберите файл для отправки по P2P',
      properties: ['openFile'],
    });
    if (res.canceled || res.filePaths.length === 0) return null;
    const filePath = res.filePaths[0];
    const data = fs.readFileSync(filePath);
    return {
      name: path.basename(filePath),
      size: data.length,
      data: new Uint8Array(data),
    };
  });

  ipcMain.handle('file:save', (_e, rawName: string, bytes: Uint8Array) => {
    const safeName = path.basename(rawName || 'received-file').replace(/[<>:"/\\|?*]/g, '_');
    const dir = path.join(app.getPath('downloads'), 'DirectDesk');
    fs.mkdirSync(dir, { recursive: true });
    let dest = path.join(dir, safeName);
    if (fs.existsSync(dest)) {
      const ext = path.extname(safeName);
      const base = path.basename(safeName, ext);
      dest = path.join(dir, `${base}_${Date.now()}${ext}`);
    }
    fs.writeFileSync(dest, Buffer.from(bytes));
    return dest;
  });

  ipcMain.handle('update:version', () => app.getVersion());
  ipcMain.handle('update:check', (_e, customUrl?: string) => {
    const cfg = readConfigFile();
    const effectiveUrl = customUrl ?? (typeof cfg.updateUrl === 'string' ? cfg.updateUrl : undefined);
    return checkForUpdates(effectiveUrl);
  });
  ipcMain.handle('update:install', async (_e, info: UpdateCandidate) => {
    await downloadAndInstallUpdate(info, (pct) => {
      mainWindow?.webContents.send('update:progress', pct);
    });
    return true;
  });

  ipcMain.handle('window:get-display-count', () => screen.getAllDisplays().length);

  ipcMain.handle('window:toggle-span-monitors', () => {
    const displays = screen.getAllDisplays();
    if (!mainWindow || displays.length < 2) {
      isSpanned = false;
      return { spanned: false, displayCount: displays.length };
    }
    if (!isSpanned) {
      if (mainWindow.isFullScreen()) {
        mainWindow.setFullScreen(false);
      }
      savedWasMaximized = mainWindow.isMaximized();
      if (savedWasMaximized) {
        mainWindow.unmaximize();
      }
      savedNormalBounds = mainWindow.getBounds();
      mainWindow.setBounds(computeSpanBounds(displays));
      isSpanned = true;
    } else {
      if (savedNormalBounds) {
        mainWindow.setBounds(savedNormalBounds);
      }
      if (savedWasMaximized) {
        mainWindow.maximize();
      }
      isSpanned = false;
    }
    return { spanned: isSpanned, displayCount: displays.length };
  });

  const notifyDisplays = () => {
    const count = screen.getAllDisplays().length;
    if (count < 2) isSpanned = false;
    mainWindow?.webContents.send('window:displays-changed', count);
  };
  screen.on('display-added', notifyDisplays);
  screen.on('display-removed', notifyDisplays);
});

app.on('will-quit', () => {
  globalShortcut.unregisterAll();
  setControlAuthorized(false);
});

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') app.quit();
});
