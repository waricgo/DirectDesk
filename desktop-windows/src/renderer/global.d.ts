import type { AppConfig } from '../main/preload';
import type { ScreenInfo } from '../../protocol/messages';
import type { UpdateCandidate } from '../shared/semver';

export interface DirectDeskApi {
  loadConfig: () => Promise<AppConfig>;
  saveConfig: (patch: Partial<AppConfig>) => Promise<AppConfig>;
  getScreens: () => Promise<ScreenInfo[]>;
  selectScreen: (screenId: string) => Promise<boolean>;
  setHostSessionAuthorized: (authorized: boolean) => Promise<boolean>;
  sendControlInput: (packet: Record<string, unknown>) => void;
  readClipboard: () => Promise<string>;
  writeClipboard: (text: string) => Promise<void>;
  pickFileToSend: () => Promise<{ name: string; size: number; data: Uint8Array } | null>;
  saveReceivedFile: (name: string, bytes: Uint8Array) => Promise<string>;
  onEmergencyStop: (cb: () => void) => () => void;
  getAppVersion: () => Promise<string>;
  checkForUpdates: (customUrl?: string) => Promise<UpdateCandidate>;
  installUpdate: (info: UpdateCandidate) => Promise<boolean>;
  onUpdateProgress: (cb: (pct: number) => void) => () => void;
  getDisplayCount: () => Promise<number>;
  toggleSpanMonitors: () => Promise<{ spanned: boolean; displayCount: number }>;
  onDisplaysChanged: (cb: (count: number) => void) => () => void;
}

declare global {
  interface Window {
    directDeskApi: DirectDeskApi;
  }
}
