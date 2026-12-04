import { schnorr } from '@noble/curves/secp256k1';
import { sha256 } from '@noble/hashes/sha256';
import { NOSTR_EPHEMERAL_KIND } from '../../../protocol/messages';

export interface NostrEvent {
  id: string;
  pubkey: string;
  created_at: number;
  kind: number;
  tags: string[][];
  content: string;
  sig: string;
}

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
}

export function generateNostrKeypair(): { privBytes: Uint8Array; pubHex: string } {
  const privBytes = schnorr.utils.randomPrivateKey();
  const pubHex = bytesToHex(schnorr.getPublicKey(privBytes));
  return { privBytes, pubHex };
}

export function serializeNostrEvent(
  pubkey: string,
  createdAt: number,
  kind: number,
  tags: string[][],
  content: string,
): string {
  return JSON.stringify([0, pubkey, createdAt, kind, tags, content]);
}

export function createEphemeralRoomEvent(
  privBytes: Uint8Array,
  roomTag: string,
  content: string,
  createdAt = Math.floor(Date.now() / 1000),
): NostrEvent {
  const pubkey = bytesToHex(schnorr.getPublicKey(privBytes));
  const tags = [['t', roomTag]];
  const serialized = serializeNostrEvent(pubkey, createdAt, NOSTR_EPHEMERAL_KIND, tags, content);
  const idBytes = sha256(new TextEncoder().encode(serialized));
  const id = bytesToHex(idBytes);
  const sig = bytesToHex(schnorr.sign(idBytes, privBytes));
  return {
    id,
    pubkey,
    created_at: createdAt,
    kind: NOSTR_EPHEMERAL_KIND,
    tags,
    content,
    sig,
  };
}

export function verifyNostrEvent(ev: NostrEvent): boolean {
  try {
    const serialized = serializeNostrEvent(ev.pubkey, ev.created_at, ev.kind, ev.tags, ev.content);
    const idBytes = sha256(new TextEncoder().encode(serialized));
    if (bytesToHex(idBytes) !== ev.id) return false;
    return schnorr.verify(ev.sig, idBytes, ev.pubkey);
  } catch {
    return false;
  }
}
