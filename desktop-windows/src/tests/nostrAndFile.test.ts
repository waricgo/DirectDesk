import { describe, expect, it } from 'vitest';
import { NOSTR_EPHEMERAL_KIND } from '../../../protocol/messages';
import {
  chunkBytesForTransfer,
  decodeFileFrame,
  FileReassembler,
} from '../shared/fileChunker';
import {
  createEphemeralRoomEvent,
  generateNostrKeypair,
  verifyNostrEvent,
} from '../shared/nostrEvent';

describe('Nostr Ephemeral Signaling & P2P File Transfer', () => {
  it('creates and verifies NIP-01 kind 25950 Schnorr ephemeral events', () => {
    const kp = generateNostrKeypair();
    const roomTag = 'a'.repeat(64);
    const ev = createEphemeralRoomEvent(kp.privBytes, roomTag, '{"v":1,"test":true}');

    expect(ev.kind).toBe(NOSTR_EPHEMERAL_KIND);
    expect(ev.tags).toEqual([['t', roomTag]]);
    expect(verifyNostrEvent(ev)).toBe(true);

    const tampered = { ...ev, content: '{"v":1,"test":false}' };
    expect(verifyNostrEvent(tampered)).toBe(false);
  });

  it('chunks and reassembles multi-chunk binary files with SHA-256 verification', async () => {
    const size = 210 * 1024 + 137; // ~210 KB (4 chunks of 64 KB)
    const original = new Uint8Array(size);
    for (let i = 0; i < size; i++) {
      original[i] = (i * 31) & 0xff;
    }

    const transferId = 'tx-001';
    let expectedSha = '';
    const frames: Uint8Array[] = [];

    for await (const item of chunkBytesForTransfer(transferId, original)) {
      frames.push(item.frame);
      const decoded = decodeFileFrame(item.frame);
      if (decoded.header.eof && decoded.header.sha256) {
        expectedSha = decoded.header.sha256;
      }
    }

    expect(frames.length).toBe(4);
    expect(expectedSha).toHaveLength(64);

    const reassembler = new FileReassembler(transferId, size, expectedSha);
    for (const f of frames) {
      const { header, payload } = decodeFileFrame(f);
      reassembler.addFrame(header, payload);
    }

    const restored = await reassembler.finalize();
    expect(restored).toEqual(original);
  });
});
