import { FILE_CHUNK_SIZE, FileChunkHeader } from '../../../protocol/messages';
import { bytesToHex, sha256Bytes } from './crypto';

export function encodeFileFrame(header: FileChunkHeader, payload: Uint8Array): Uint8Array {
  const headerBytes = new TextEncoder().encode(JSON.stringify(header));
  const out = new Uint8Array(2 + headerBytes.length + payload.length);
  const view = new DataView(out.buffer);
  view.setUint16(0, headerBytes.length, false); // big-endian
  out.set(headerBytes, 2);
  out.set(payload, 2 + headerBytes.length);
  return out;
}

export function decodeFileFrame(frame: Uint8Array): { header: FileChunkHeader; payload: Uint8Array } {
  if (frame.length < 2) throw new Error('Corrupt file frame: too short');
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  const headerLen = view.getUint16(0, false);
  if (frame.length < 2 + headerLen) throw new Error('Corrupt file frame: truncated header');
  const headerStr = new TextDecoder().decode(frame.subarray(2, 2 + headerLen));
  const header = JSON.parse(headerStr) as FileChunkHeader;
  const payload = frame.subarray(2 + headerLen);
  return { header, payload };
}

export async function* chunkBytesForTransfer(
  transferId: string,
  bytes: Uint8Array,
  chunkSize = FILE_CHUNK_SIZE,
): AsyncGenerator<{ frame: Uint8Array; offset: number; totalSize: number }> {
  const totalSize = bytes.length;
  const fullSha256 = bytesToHex(await sha256Bytes(bytes));
  if (totalSize === 0) {
    yield {
      frame: encodeFileFrame(
        { transferId, offset: 0, totalSize: 0, eof: true, sha256: fullSha256 },
        new Uint8Array(0),
      ),
      offset: 0,
      totalSize: 0,
    };
    return;
  }
  for (let offset = 0; offset < totalSize; offset += chunkSize) {
    const end = Math.min(offset + chunkSize, totalSize);
    const eof = end >= totalSize;
    const slice = bytes.subarray(offset, end);
    const header: FileChunkHeader = {
      transferId,
      offset,
      totalSize,
      eof,
      ...(eof ? { sha256: fullSha256 } : {}),
    };
    yield {
      frame: encodeFileFrame(header, slice),
      offset: end,
      totalSize,
    };
  }
}

export class FileReassembler {
  private readonly chunks: Uint8Array[] = [];
  private received = 0;

  constructor(
    public readonly transferId: string,
    public readonly expectedSize: number,
    public readonly expectedSha256: string,
  ) {}

  addFrame(header: FileChunkHeader, payload: Uint8Array): { done: boolean; progress: number } {
    if (header.transferId !== this.transferId) {
      throw new Error('Mismatched transferId');
    }
    this.chunks.push(new Uint8Array(payload));
    this.received += payload.length;
    const progress = this.expectedSize > 0 ? Math.min(1, this.received / this.expectedSize) : 1;
    return { done: header.eof, progress };
  }

  async finalize(): Promise<Uint8Array> {
    const out = new Uint8Array(this.received);
    let pos = 0;
    for (const c of this.chunks) {
      out.set(c, pos);
      pos += c.length;
    }
    if (out.length !== this.expectedSize) {
      throw new Error(`Size mismatch: expected ${this.expectedSize}, got ${out.length}`);
    }
    const actualSha = bytesToHex(await sha256Bytes(out));
    if (actualSha.toLowerCase() !== this.expectedSha256.toLowerCase()) {
      throw new Error(`SHA-256 mismatch: expected ${this.expectedSha256}, got ${actualSha}`);
    }
    return out;
  }
}
