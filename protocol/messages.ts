export type PlatformKind = 'windows' | 'macos' | 'linux' | 'android' | 'android_tv';

export type StreamResolutionPreset = 'auto' | '720p' | '1080p' | '1440p' | 'original';

export interface ScreenInfo {
  id: string;
  name: string;
  width: number;
  height: number;
  isPrimary: boolean;
}

export interface IceServerConfig {
  urls: string | string[];
  username?: string;
  credential?: string;
}

export interface EncryptedEnvelope {
  v: 1;
  senderSessionId: string;
  targetSessionId?: string;
  ephPubSpkiB64: string;
  ivB64: string;
  dataB64: string; // ciphertext || 16-byte GCM auth tag
}

export type UnencryptedHandshakeSignal =
  | {
      v: 1;
      kind: 'sig_hello';
      senderSessionId: string;
      ephPubSpkiB64: string;
      senderRole: 'client' | 'host';
    }
  | {
      v: 1;
      kind: 'sig_hello_ack';
      senderSessionId: string;
      targetSessionId: string;
      ephPubSpkiB64: string;
      senderRole: 'host';
    };

export type SignalingPayload =
  | { type: 'offer'; sdp: string }
  | { type: 'answer'; sdp: string }
  | { type: 'ice'; candidate: string; sdpMid: string | null; sdpMLineIndex: number | null }
  | { type: 'bye'; reason?: string };

export type AndroidNavAction =
  | 'HOME'
  | 'BACK'
  | 'RECENTS'
  | 'NOTIFICATIONS'
  | 'DPAD_UP'
  | 'DPAD_DOWN'
  | 'DPAD_LEFT'
  | 'DPAD_RIGHT'
  | 'DPAD_CENTER'
  | 'VOL_UP'
  | 'VOL_DOWN';

export type ControlPacket =
  | {
      type: 'auth_hello';
      deviceId: string;
      deviceName: string;
      pubKeySpkiB64: string;
      authMode: 'prompt' | 'password';
    }
  | {
      type: 'auth_challenge';
      nonceB64: string;
      saltB64?: string;
      iterations?: number;
      requirePassword: boolean;
    }
  | {
      type: 'auth_response';
      hmacB64?: string;
      signatureB64: string;
    }
  | {
      type: 'auth_result';
      ok: boolean;
      reason?: string;
      screens?: ScreenInfo[];
      platform: PlatformKind;
      deviceName?: string;
    }
  | { type: 'mouse_move'; xNorm: number; yNorm: number; screenId?: string }
  | { type: 'mouse_button'; button: 'left' | 'right' | 'middle'; down: boolean; xNorm: number; yNorm: number }
  | { type: 'mouse_wheel'; deltaX: number; deltaY: number }
  | {
      type: 'touch_gesture';
      action: 'tap' | 'long_press' | 'swipe';
      points: Array<{ xNorm: number; yNorm: number }>;
      durationMs: number;
    }
  | {
      type: 'key_event';
      code: string;
      key: string;
      down: boolean;
      ctrl?: boolean;
      alt?: boolean;
      shift?: boolean;
      meta?: boolean;
    }
  | { type: 'text_input'; text: string }
  | { type: 'android_nav'; action: AndroidNavAction }
  | { type: 'select_screen'; screenId: string }
  | { type: 'set_stream_config'; preset: StreamResolutionPreset; maxFps?: number }
  | { type: 'clipboard_sync'; text: string }
  | { type: 'file_offer'; transferId: string; name: string; size: number; sha256: string }
  | { type: 'file_accept'; transferId: string; accepted: boolean; reason?: string }
  | { type: 'renegotiate_offer'; sdp: string }
  | { type: 'renegotiate_answer'; sdp: string }
  | { type: 'session_bye'; reason?: string };

export interface FileChunkHeader {
  transferId: string;
  offset: number;
  totalSize: number;
  eof: boolean;
  sha256?: string;
}

export const DEFAULT_RELAYS = [
  'wss://relay.damus.io',
  'wss://nos.lol',
  'wss://relay.primal.net',
  'wss://relay.snort.social',
  'wss://offchain.pub',
  'wss://nostr.mom',
] as const;

export const DEFAULT_ICE_SERVERS: IceServerConfig[] = [
  { urls: 'stun:stun.l.google.com:19302' },
  { urls: 'stun:stun1.l.google.com:19302' },
  { urls: 'stun:stun2.l.google.com:19302' },
  { urls: 'stun:stun.cloudflare.com:3478' },
];

export const NOSTR_EPHEMERAL_KIND = 25950;
export const PBKDF2_ITERATIONS = 600_000;
export const FILE_CHUNK_SIZE = 64 * 1024;
