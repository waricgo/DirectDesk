import type { AppConfig } from '../main/preload';
import type { ScreenInfo } from '../../protocol/messages';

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
}

declare global {
  interface Window {
    directDeskApi: DirectDeskApi;
  }
}
