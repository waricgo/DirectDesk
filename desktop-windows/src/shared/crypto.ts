import { EncryptedEnvelope, PBKDF2_ITERATIONS } from '../../../protocol/messages';

const HKDF_SALT = new TextEncoder().encode('directdesk-hkdf-salt-v1');
const HKDF_INFO = new TextEncoder().encode('directdesk-sig-v1');

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

export function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
}

export function normalizeDeviceId(input: string): string {
  return input.replace(/\D/g, '');
}

export function formatDeviceId(raw: string): string {
  const digits = normalizeDeviceId(raw);
  if (digits.length !== 9) return digits;
  return `${digits.slice(0, 3)} ${digits.slice(3, 6)} ${digits.slice(6, 9)}`;
}

export function isValidDeviceId(input: string): boolean {
  const digits = normalizeDeviceId(input);
  return /^\d{9}$/.test(digits) && Number(digits) >= 100000000;
}

export function generateDeviceId(): string {
  const arr = new Uint32Array(1);
  crypto.getRandomValues(arr);
  const num = 100000000 + (arr[0] % 900000000);
  return String(num);
}

export async function sha256Bytes(data: Uint8Array): Promise<Uint8Array> {
  const copy = new Uint8Array(data);
  const digest = await crypto.subtle.digest('SHA-256', copy.buffer);
  return new Uint8Array(digest);
}

export async function computeRoomTag(deviceId: string): Promise<string> {
  const normalized = normalizeDeviceId(deviceId);
  const bytes = new TextEncoder().encode(`directdesk-v1:room:${normalized}`);
  return bytesToHex(await sha256Bytes(bytes));
}

export async function computeKeyFingerprint(pubKeySpkiB64: string): Promise<string> {
  const hash = await sha256Bytes(base64ToBytes(pubKeySpkiB64));
  return bytesToHex(hash).slice(0, 8).toUpperCase();
}

export async function computePairingCode(pubKeyA: string, pubKeyB: string): Promise<string> {
  const sorted = [pubKeyA, pubKeyB].sort().join('|');
  const hash = await sha256Bytes(new TextEncoder().encode(sorted));
  const val = ((hash[0] << 8) | hash[1]) % 10000;
  return String(val).padStart(4, '0');
}

// Persistent ECDSA P-256 identity keypair
export interface StoredIdentity {
  pubKeySpkiB64: string;
  privKeyPkcs8B64: string;
}

export async function generateIdentityKeyPair(): Promise<StoredIdentity> {
  const kp = await crypto.subtle.generateKey(
    { name: 'ECDSA', namedCurve: 'P-256' },
    true,
    ['sign', 'verify'],
  );
  const spki = new Uint8Array(await crypto.subtle.exportKey('spki', kp.publicKey));
  const pkcs8 = new Uint8Array(await crypto.subtle.exportKey('pkcs8', kp.privateKey));
  return {
    pubKeySpkiB64: bytesToBase64(spki),
    privKeyPkcs8B64: bytesToBase64(pkcs8),
  };
}

export async function signWithIdentity(privKeyPkcs8B64: string, data: Uint8Array): Promise<string> {
  const privKey = await crypto.subtle.importKey(
    'pkcs8',
    new Uint8Array(base64ToBytes(privKeyPkcs8B64)).buffer,
    { name: 'ECDSA', namedCurve: 'P-256' },
    false,
    ['sign'],
  );
  const sig = await crypto.subtle.sign(
    { name: 'ECDSA', hash: 'SHA-256' },
    privKey,
    new Uint8Array(data).buffer,
  );
  // WebCrypto returns 64-byte IEEE P1363 (r || s)
  return bytesToBase64(new Uint8Array(sig));
}

export async function verifyIdentitySignature(
  pubKeySpkiB64: string,
  data: Uint8Array,
  signatureB64: string,
): Promise<boolean> {
  try {
    const pubKey = await crypto.subtle.importKey(
      'spki',
      new Uint8Array(base64ToBytes(pubKeySpkiB64)).buffer,
      { name: 'ECDSA', namedCurve: 'P-256' },
      false,
      ['verify'],
    );
    return await crypto.subtle.verify(
      { name: 'ECDSA', hash: 'SHA-256' },
      pubKey,
      new Uint8Array(base64ToBytes(signatureB64)).buffer,
      new Uint8Array(data).buffer,
    );
  } catch {
    return false;
  }
}

// Ephemeral ECDH P-256 + HKDF-SHA256 + AES-256-GCM signaling encryption
export interface EphemeralEcdh {
  keyPair: CryptoKeyPair;
  pubSpkiB64: string;
}

export async function generateEphemeralEcdh(): Promise<EphemeralEcdh> {
  const keyPair = await crypto.subtle.generateKey(
    { name: 'ECDH', namedCurve: 'P-256' },
    true,
    ['deriveBits'],
  );
  const spki = new Uint8Array(await crypto.subtle.exportKey('spki', keyPair.publicKey));
  return { keyPair, pubSpkiB64: bytesToBase64(spki) };
}

export async function deriveAesKeyFromEcdh(
  myPrivKey: CryptoKey,
  peerPubSpkiB64: string,
): Promise<CryptoKey> {
  const peerPub = await crypto.subtle.importKey(
    'spki',
    new Uint8Array(base64ToBytes(peerPubSpkiB64)).buffer,
    { name: 'ECDH', namedCurve: 'P-256' },
    false,
    [],
  );
  const sharedBits = await crypto.subtle.deriveBits(
    { name: 'ECDH', public: peerPub },
    myPrivKey,
    256,
  );
  const hkdfBase = await crypto.subtle.importKey('raw', sharedBits, 'HKDF', false, ['deriveKey']);
  return await crypto.subtle.deriveKey(
    {
      name: 'HKDF',
      hash: 'SHA-256',
      salt: HKDF_SALT,
      info: HKDF_INFO,
    },
    hkdfBase,
    { name: 'AES-GCM', length: 256 },
    false,
    ['encrypt', 'decrypt'],
  );
}

export async function encryptSignalingPayload(
  myEph: EphemeralEcdh,
  peerPubSpkiB64: string,
  senderSessionId: string,
  payload: unknown,
  targetSessionId?: string,
): Promise<EncryptedEnvelope> {
  const aesKey = await deriveAesKeyFromEcdh(myEph.keyPair.privateKey, peerPubSpkiB64);
  const iv = new Uint8Array(12);
  crypto.getRandomValues(iv);
  const plaintext = new TextEncoder().encode(JSON.stringify(payload));
  const cipherBuf = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, aesKey, plaintext);
  return {
    v: 1,
    senderSessionId,
    ...(targetSessionId ? { targetSessionId } : {}),
    ephPubSpkiB64: myEph.pubSpkiB64,
    ivB64: bytesToBase64(iv),
    dataB64: bytesToBase64(new Uint8Array(cipherBuf)),
  };
}

export async function decryptSignalingPayload<T = unknown>(
  myEph: EphemeralEcdh,
  envelope: EncryptedEnvelope,
): Promise<T> {
  const aesKey = await deriveAesKeyFromEcdh(myEph.keyPair.privateKey, envelope.ephPubSpkiB64);
  const iv = new Uint8Array(base64ToBytes(envelope.ivB64));
  const data = new Uint8Array(base64ToBytes(envelope.dataB64));
  const plainBuf = await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, aesKey, data);
  return JSON.parse(new TextDecoder().decode(plainBuf)) as T;
}

// PBKDF2-HMAC-SHA256 Password Storage & HMAC Challenge-Response
export interface PasswordRecord {
  saltB64: string;
  verifierB64: string;
  iterations: number;
}

export async function derivePasswordVerifier(
  password: string,
  saltBytes: Uint8Array,
  iterations = PBKDF2_ITERATIONS,
): Promise<Uint8Array> {
  const baseKey = await crypto.subtle.importKey(
    'raw',
    new TextEncoder().encode(password),
    'PBKDF2',
    false,
    ['deriveBits'],
  );
  const bits = await crypto.subtle.deriveBits(
    {
      name: 'PBKDF2',
      hash: 'SHA-256',
      salt: new Uint8Array(saltBytes).buffer,
      iterations,
    },
    baseKey,
    256,
  );
  return new Uint8Array(bits);
}

export async function createPasswordRecord(password: string): Promise<PasswordRecord> {
  const salt = new Uint8Array(16);
  crypto.getRandomValues(salt);
  const verifier = await derivePasswordVerifier(password, salt, PBKDF2_ITERATIONS);
  return {
    saltB64: bytesToBase64(salt),
    verifierB64: bytesToBase64(verifier),
    iterations: PBKDF2_ITERATIONS,
  };
}

export async function computeChallengeHmac(
  verifierBytes: Uint8Array,
  nonceBytes: Uint8Array,
): Promise<string> {
  const hmacKey = await crypto.subtle.importKey(
    'raw',
    new Uint8Array(verifierBytes).buffer,
    { name: 'HMAC', hash: 'SHA-256' },
    false,
    ['sign'],
  );
  const mac = await crypto.subtle.sign('HMAC', hmacKey, new Uint8Array(nonceBytes).buffer);
  return bytesToBase64(new Uint8Array(mac));
}

export function constantTimeEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

export async function verifyChallengeResponse(
  record: PasswordRecord,
  nonceB64: string,
  clientHmacB64: string,
): Promise<boolean> {
  const expected = await computeChallengeHmac(
    base64ToBytes(record.verifierB64),
    base64ToBytes(nonceB64),
  );
  return constantTimeEqual(base64ToBytes(expected), base64ToBytes(clientHmacB64));
}

export class AuthRateLimiter {
  private failures = new Map<string, { count: number; blockedUntil: number }>();

  constructor(
    private readonly maxAttempts = 5,
    private readonly cooldownMs = 5 * 60 * 1000,
  ) {}

  isBlocked(peerKey: string, now = Date.now()): { blocked: boolean; remainingSec: number } {
    const entry = this.failures.get(peerKey);
    if (!entry) return { blocked: false, remainingSec: 0 };
    if (entry.blockedUntil > now) {
      return { blocked: true, remainingSec: Math.ceil((entry.blockedUntil - now) / 1000) };
    }
    if (entry.blockedUntil > 0 && entry.blockedUntil <= now) {
      this.failures.delete(peerKey);
    }
    return { blocked: false, remainingSec: 0 };
  }

  recordFailure(peerKey: string, now = Date.now()): { blocked: boolean; attemptsLeft: number } {
    const prev = this.failures.get(peerKey) ?? { count: 0, blockedUntil: 0 };
    const count = prev.count + 1;
    if (count >= this.maxAttempts) {
      this.failures.set(peerKey, { count, blockedUntil: now + this.cooldownMs });
      return { blocked: true, attemptsLeft: 0 };
    }
    this.failures.set(peerKey, { count, blockedUntil: 0 });
    return { blocked: false, attemptsLeft: this.maxAttempts - count };
  }

  recordSuccess(peerKey: string): void {
    this.failures.delete(peerKey);
  }
}
