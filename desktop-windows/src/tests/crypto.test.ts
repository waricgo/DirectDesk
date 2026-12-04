import { describe, expect, it } from 'vitest';
import {
  AuthRateLimiter,
  base64ToBytes,
  computeChallengeHmac,
  computePairingCode,
  computeRoomTag,
  createPasswordRecord,
  decryptSignalingPayload,
  derivePasswordVerifier,
  encryptSignalingPayload,
  formatDeviceId,
  generateDeviceId,
  generateEphemeralEcdh,
  generateIdentityKeyPair,
  isValidDeviceId,
  signWithIdentity,
  verifyChallengeResponse,
  verifyIdentitySignature,
} from '../shared/crypto';

describe('DirectDesk Cryptography & Auth Security', () => {
  it('generates and validates 9-digit device IDs', () => {
    for (let i = 0; i < 20; i++) {
      const id = generateDeviceId();
      expect(isValidDeviceId(id)).toBe(true);
      expect(formatDeviceId(id)).toMatch(/^\d{3} \d{3} \d{3}$/);
    }
    expect(isValidDeviceId('12345')).toBe(false);
    expect(isValidDeviceId('000123456')).toBe(false);
  });

  it('derives identical room tags regardless of spacing', async () => {
    const a = await computeRoomTag('482 910 334');
    const b = await computeRoomTag('482-910-334');
    const c = await computeRoomTag('482910334');
    expect(a).toBe(b);
    expect(b).toBe(c);
    expect(a).toHaveLength(64);
  });

  it('encrypts and decrypts signaling payloads with ECDH P-256 + AES-256-GCM and rejects tampering', async () => {
    const clientEph = await generateEphemeralEcdh();
    const hostEph = await generateEphemeralEcdh();

    const secretOffer = { type: 'offer', sdp: 'v=0\r\no=- 12345 2 IN IP4 127.0.0.1' };
    const env = await encryptSignalingPayload(
      clientEph,
      hostEph.pubSpkiB64,
      'client-1',
      secretOffer,
      'host-1',
    );

    const decoded = await decryptSignalingPayload<typeof secretOffer>(hostEph, env);
    expect(decoded).toEqual(secretOffer);

    // Tamper 1 byte in ciphertext
    const raw = base64ToBytes(env.dataB64);
    raw[0] ^= 0xff;
    const tampered = { ...env, dataB64: btoa(String.fromCharCode(...raw)) };
    await expect(decryptSignalingPayload(hostEph, tampered)).rejects.toThrow();
  });

  it('signs and verifies persistent ECDSA P-256 device identity and pairing codes', async () => {
    const idA = await generateIdentityKeyPair();
    const idB = await generateIdentityKeyPair();
    const nonce = crypto.getRandomValues(new Uint8Array(32));

    const sig = await signWithIdentity(idA.privKeyPkcs8B64, nonce);
    expect(await verifyIdentitySignature(idA.pubKeySpkiB64, nonce, sig)).toBe(true);
    expect(await verifyIdentitySignature(idB.pubKeySpkiB64, nonce, sig)).toBe(false);

    const codeAB = await computePairingCode(idA.pubKeySpkiB64, idB.pubKeySpkiB64);
    const codeBA = await computePairingCode(idB.pubKeySpkiB64, idA.pubKeySpkiB64);
    expect(codeAB).toBe(codeBA);
    expect(codeAB).toMatch(/^\d{4}$/);
  });

  it('verifies PBKDF2-HMAC-SHA256 password challenge-response and rejects wrong password', async () => {
    const record = await createPasswordRecord('ТестПароль2026!');
    expect(record.iterations).toBe(600_000);

    const nonce = crypto.getRandomValues(new Uint8Array(32));
    const nonceB64 = btoa(String.fromCharCode(...nonce));

    const clientVerifier = await derivePasswordVerifier(
      'ТестПароль2026!',
      base64ToBytes(record.saltB64),
      record.iterations,
    );
    const clientHmac = await computeChallengeHmac(clientVerifier, nonce);
    expect(await verifyChallengeResponse(record, nonceB64, clientHmac)).toBe(true);

    const wrongVerifier = await derivePasswordVerifier(
      'wrong-pass',
      base64ToBytes(record.saltB64),
      record.iterations,
    );
    const wrongHmac = await computeChallengeHmac(wrongVerifier, nonce);
    expect(await verifyChallengeResponse(record, nonceB64, wrongHmac)).toBe(false);
  }, 15000);

  it('locks out peer after 5 failed password attempts for 5 minutes', () => {
    const limiter = new AuthRateLimiter(5, 300_000);
    const key = 'peer-pub-key';
    const t0 = 1_000_000;

    for (let i = 0; i < 4; i++) {
      const res = limiter.recordFailure(key, t0 + i * 1000);
      expect(res.blocked).toBe(false);
      expect(res.attemptsLeft).toBe(4 - i);
    }
    const fifth = limiter.recordFailure(key, t0 + 4000);
    expect(fifth.blocked).toBe(true);

    expect(limiter.isBlocked(key, t0 + 60_000).blocked).toBe(true);
    expect(limiter.isBlocked(key, t0 + 305_000).blocked).toBe(false);
  });
});
