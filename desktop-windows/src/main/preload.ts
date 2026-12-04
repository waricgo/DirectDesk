import { contextBridge, ipcRenderer } from 'electron';

export interface SavedContact {
  deviceId: string;
  label: string;
  platform?: 'windows' | 'android' | 'android_tv';
  lastSeenAt?: number;
}

export interface TrustedPeer {
  pubKeySpkiB64: string;
  fingerprint: string;
  deviceName: string;
  deviceId: string;
  addedAt: number;
}

export interface AppConfig {
  deviceId: string;
  deviceName: string;
  language?: string;
  identity: {
    pubKeySpkiB64: string;
    privKeyPkcs8B64: string;
  } | null;
  passwordRecord: {
    saltB64: string;
    verifierB64: string;
    iterations: number;
  } | null;
  trustedPeers: TrustedPeer[];
  contacts: SavedContact[];
  relays: string[];
  turnConfig: {
    urls: string;
    username: string;
    credential: string;
  } | null;
}

contextBridge.exposeInMainWorld('directDeskApi', {
  loadConfig: (): Promise<AppConfig> => ipcRenderer.invoke('config:load'),
  saveConfig: (patch: Partial<AppConfig>): Promise<AppConfig> =>
    ipcRenderer.invoke('config:save', patch),
  getScreens: () => ipcRenderer.invoke('screen:list'),
  selectScreen: (screenId: string) => ipcRenderer.invoke('screen:select', screenId),
  setHostSessionAuthorized: (authorized: boolean) =>
    ipcRenderer.invoke('control:authorize', authorized),
  sendControlInput: (packet: Record<string, unknown>) =>
    ipcRenderer.send('control:inject', packet),
  readClipboard: (): Promise<string> => ipcRenderer.invoke('clipboard:read'),
  writeClipboard: (text: string): Promise<void> => ipcRenderer.invoke('clipboard:write', text),
  pickFileToSend: (): Promise<{ name: string; size: number; data: Uint8Array } | null> =>
    ipcRenderer.invoke('file:pick'),
  saveReceivedFile: (name: string, bytes: Uint8Array): Promise<string> =>
    ipcRenderer.invoke('file:save', name, bytes),
  onEmergencyStop: (cb: () => void) => {
    const listener = () => cb();
    ipcRenderer.on('session:emergency-stop', listener);
    return () => ipcRenderer.removeListener('session:emergency-stop', listener);
  },
});
