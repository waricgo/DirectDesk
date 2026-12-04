import {
  DEFAULT_RELAYS,
  EncryptedEnvelope,
  NOSTR_EPHEMERAL_KIND,
  SignalingPayload,
  UnencryptedHandshakeSignal,
} from '../../../../protocol/messages';
import {
  computeRoomTag,
  decryptSignalingPayload,
  encryptSignalingPayload,
  EphemeralEcdh,
  generateEphemeralEcdh,
} from '../../shared/crypto';
import {
  createEphemeralRoomEvent,
  generateNostrKeypair,
  NostrEvent,
  verifyNostrEvent,
} from '../../shared/nostrEvent';

export type SignalingRole = 'host' | 'client';

export interface SignalingCallbacks {
  onRelayStatus?: (connectedCount: number, totalCount: number) => void;
  onPeerReady?: (peerSessionId: string) => void;
  onPayload: (peerSessionId: string, payload: SignalingPayload) => void;
  onError?: (err: string) => void;
}

export class NostrSignalingClient {
  private readonly sessionId = crypto.randomUUID();
  private readonly nostrKeys = generateNostrKeypair();
  private ephEcdh!: EphemeralEcdh;
  private roomTag = '';
  private sockets: WebSocket[] = [];
  private seenEvents = new Set<string>();
  private peerEphKeys = new Map<string, string>();
  private helloRetryTimer: ReturnType<typeof setInterval> | null = null;
  private closed = false;
  private subId = `dd_${Math.random().toString(36).slice(2, 10)}`;

  constructor(
    private readonly role: SignalingRole,
    private readonly targetRoomDeviceId: string,
    private readonly relays: string[] = [...DEFAULT_RELAYS],
    private readonly callbacks: SignalingCallbacks,
  ) {}

  get mySessionId(): string {
    return this.sessionId;
  }

  async start(): Promise<void> {
    this.closed = false;
    this.ephEcdh = await generateEphemeralEcdh();
    this.roomTag = await computeRoomTag(this.targetRoomDeviceId);

    const openPromises = this.relays.map((url) => this.connectRelay(url));
    await Promise.race([
      Promise.allSettled(openPromises),
      new Promise((res) => setTimeout(res, 2500)),
    ]);

    if (this.role === 'client' && !this.closed) {
      await this.sendHello();
      this.helloRetryTimer = setInterval(() => {
        if (this.peerEphKeys.size === 0 && !this.closed) {
          void this.sendHello();
        } else if (this.helloRetryTimer) {
          clearInterval(this.helloRetryTimer);
          this.helloRetryTimer = null;
        }
      }, 2000);
    }
  }

  private connectRelay(url: string): Promise<void> {
    return new Promise((resolve) => {
      try {
        const ws = new WebSocket(url);
        this.sockets.push(ws);

        ws.onopen = () => {
          if (this.closed) {
            ws.close();
            resolve();
            return;
          }
          const since = Math.floor(Date.now() / 1000) - 30;
          ws.send(
            JSON.stringify([
              'REQ',
              this.subId,
              {
                kinds: [NOSTR_EPHEMERAL_KIND],
                '#t': [this.roomTag],
                since,
              },
            ]),
          );
          this.reportRelayStatus();
          resolve();
        };

        ws.onmessage = (msg) => {
          void this.handleRelayMessage(String(msg.data));
        };

        ws.onerror = () => {
          this.reportRelayStatus();
          resolve();
        };

        ws.onclose = () => {
          this.reportRelayStatus();
          resolve();
        };
      } catch {
        resolve();
      }
    });
  }

  private reportRelayStatus(): void {
    const openCount = this.sockets.filter((s) => s.readyState === WebSocket.OPEN).length;
    this.callbacks.onRelayStatus?.(openCount, this.relays.length);
  }

  private publishContent(contentObj: unknown): void {
    if (this.closed) return;
    const ev = createEphemeralRoomEvent(
      this.nostrKeys.privBytes,
      this.roomTag,
      JSON.stringify(contentObj),
    );
    this.seenEvents.add(ev.id);
    const frame = JSON.stringify(['EVENT', ev]);
    for (const ws of this.sockets) {
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(frame);
      }
    }
  }

  private async sendHello(): Promise<void> {
    const hello: UnencryptedHandshakeSignal = {
      v: 1,
      kind: 'sig_hello',
      senderSessionId: this.sessionId,
      ephPubSpkiB64: this.ephEcdh.pubSpkiB64,
      senderRole: 'client',
    };
    this.publishContent(hello);
  }

  private sendHelloAck(targetSessionId: string): void {
    const ack: UnencryptedHandshakeSignal = {
      v: 1,
      kind: 'sig_hello_ack',
      senderSessionId: this.sessionId,
      targetSessionId,
      ephPubSpkiB64: this.ephEcdh.pubSpkiB64,
      senderRole: 'host',
    };
    this.publishContent(ack);
  }

  async sendEncrypted(targetPeerSessionId: string, payload: SignalingPayload): Promise<void> {
    const peerPub = this.peerEphKeys.get(targetPeerSessionId);
    if (!peerPub) return;
    const env = await encryptSignalingPayload(
      this.ephEcdh,
      peerPub,
      this.sessionId,
      payload,
      targetPeerSessionId,
    );
    this.publishContent(env);
  }

  private async handleRelayMessage(raw: string): Promise<void> {
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return;
    }
    if (!Array.isArray(parsed) || parsed[0] !== 'EVENT' || parsed.length < 3) return;
    const ev = parsed[2] as NostrEvent;
    if (!ev || typeof ev.id !== 'string' || this.seenEvents.has(ev.id)) return;
    this.seenEvents.add(ev.id);

    if (ev.kind !== NOSTR_EPHEMERAL_KIND || !verifyNostrEvent(ev)) return;

    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(ev.content) as Record<string, unknown>;
    } catch {
      return;
    }

    const senderSessionId = msg.senderSessionId;
    if (typeof senderSessionId !== 'string' || senderSessionId === this.sessionId) return;

    if (msg.kind === 'sig_hello' && this.role === 'host') {
      const hello = msg as unknown as UnencryptedHandshakeSignal;
      const isNew = !this.peerEphKeys.has(hello.senderSessionId);
      this.peerEphKeys.set(hello.senderSessionId, hello.ephPubSpkiB64);
      this.sendHelloAck(hello.senderSessionId);
      if (isNew) {
        this.callbacks.onPeerReady?.(hello.senderSessionId);
      }
      return;
    }

    if (msg.kind === 'sig_hello_ack' && this.role === 'client') {
      const ack = msg as unknown as UnencryptedHandshakeSignal;
      if (ack.kind === 'sig_hello_ack' && ack.targetSessionId === this.sessionId) {
        const isNew = !this.peerEphKeys.has(ack.senderSessionId);
        this.peerEphKeys.set(ack.senderSessionId, ack.ephPubSpkiB64);
        if (this.helloRetryTimer) {
          clearInterval(this.helloRetryTimer);
          this.helloRetryTimer = null;
        }
        if (isNew) {
          this.callbacks.onPeerReady?.(ack.senderSessionId);
        }
      }
      return;
    }

    if (typeof msg.ivB64 === 'string' && typeof msg.dataB64 === 'string') {
      const env = msg as unknown as EncryptedEnvelope;
      if (env.targetSessionId && env.targetSessionId !== this.sessionId) return;
      try {
        const payload = await decryptSignalingPayload<SignalingPayload>(this.ephEcdh, env);
        this.callbacks.onPayload(env.senderSessionId, payload);
      } catch {
        // Ignore messages encrypted for another session or tampered
      }
    }
  }

  close(): void {
    this.closed = true;
    if (this.helloRetryTimer) {
      clearInterval(this.helloRetryTimer);
      this.helloRetryTimer = null;
    }
    for (const ws of this.sockets) {
      try {
        if (ws.readyState === WebSocket.OPEN) {
          ws.send(JSON.stringify(['CLOSE', this.subId]));
        }
        ws.close();
      } catch {
        // ignore
      }
    }
    this.sockets = [];
  }
}
