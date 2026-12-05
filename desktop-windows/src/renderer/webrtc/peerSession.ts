import {
  ControlPacket,
  DEFAULT_ICE_SERVERS,
  FILE_CHUNK_SIZE,
  IceServerConfig,
  PlatformKind,
  ScreenInfo,
  SignalingPayload,
  StreamResolutionPreset,
} from '../../../../protocol/messages';
import {
  AuthRateLimiter,
  base64ToBytes,
  bytesToBase64,
  bytesToHex,
  computeChallengeHmac,
  computeKeyFingerprint,
  computePairingCode,
  derivePasswordVerifier,
  PasswordRecord,
  sha256Bytes,
  signWithIdentity,
  StoredIdentity,
  verifyChallengeResponse,
  verifyIdentitySignature,
} from '../../shared/crypto';
import {
  chunkBytesForTransfer,
  decodeFileFrame,
  FileReassembler,
} from '../../shared/fileChunker';
import { NostrSignalingClient } from '../signaling/nostrSignaling';

export interface IncomingAuthPrompt {
  deviceId: string;
  deviceName: string;
  pubKeySpkiB64: string;
  fingerprint: string;
  pairingCode: string;
  resolve: (decision: 'allow' | 'allow_trust' | 'deny') => void;
}

export interface PeerSessionEvents {
  onStateChange: (state: string) => void;
  onRemoteStream?: (stream: MediaStream) => void;
  onAuthPrompt?: (prompt: IncomingAuthPrompt) => void;
  onAuthenticated?: (info: {
    platform: PlatformKind;
    deviceName?: string;
    screens?: ScreenInfo[];
  }) => void;
  onAuthFailed?: (reason: string) => void;
  onClipboardReceived?: (text: string) => void;
  onFileProgress?: (info: {
    transferId: string;
    name: string;
    direction: 'send' | 'receive';
    progress: number;
    savedPath?: string;
  }) => void;
  onTrustPeerAdded?: (peer: {
    pubKeySpkiB64: string;
    fingerprint: string;
    deviceName: string;
    deviceId: string;
    addedAt: number;
  }) => void;
  onStats?: (stats: { rttMs: number; fps: number; bitrateKbps: number }) => void;
  onClosed?: (reason?: string) => void;
}

export interface SessionConfig {
  myDeviceId: string;
  myDeviceName: string;
  identity: StoredIdentity;
  relays: string[];
  turnConfig?: { urls: string; username: string; credential: string } | null;
  passwordRecord?: PasswordRecord | null;
  trustedPubKeys?: Set<string>;
}

const hostRateLimiter = new AuthRateLimiter(5, 5 * 60 * 1000);

export class PeerSessionController {
  private pc: RTCPeerConnection | null = null;
  private signaling: NostrSignalingClient | null = null;
  private controlChannel: RTCDataChannel | null = null;
  private fileChannel: RTCDataChannel | null = null;
  private localStream: MediaStream | null = null;
  private remotePeerSessionId: string | null = null;
  private pendingIce: RTCIceCandidateInit[] = [];
  private activeTransfers = new Map<string, { name: string; reassembler: FileReassembler }>();
  private outgoingOffers = new Map<string, { name: string; bytes: Uint8Array }>();
  private statsTimer: ReturnType<typeof setInterval> | null = null;
  private lastBytesRecv = 0;
  private lastStatsTs = 0;
  private closed = false;

  // Client auth state
  private connectPassword = '';
  private clientAuthMode: 'prompt' | 'password' = 'prompt';
  private pendingNonceBytes: Uint8Array | null = null;

  // Host auth state
  private hostChallengeNonceB64: string | null = null;
  private hostPeerHello: Extract<ControlPacket, { type: 'auth_hello' }> | null = null;
  private hostAuthenticated = false;
  private hostStreamPreset: StreamResolutionPreset = 'auto';
  private hostNativeWidth = 0;
  private hostNativeHeight = 0;

  constructor(
    private readonly role: 'host' | 'client',
    private readonly config: SessionConfig,
    private readonly events: PeerSessionEvents,
  ) {}

  private buildIceServers(): IceServerConfig[] {
    const servers: IceServerConfig[] = [...DEFAULT_ICE_SERVERS];
    if (this.config.turnConfig && this.config.turnConfig.urls.trim()) {
      servers.push({
        urls: this.config.turnConfig.urls.trim(),
        username: this.config.turnConfig.username.trim() || undefined,
        credential: this.config.turnConfig.credential.trim() || undefined,
      });
    }
    return servers;
  }

  async startHost(): Promise<void> {
    this.events.onStateChange('Ожидание входящего подключения (Nostr P2P)...');
    this.signaling = new NostrSignalingClient(
      'host',
      this.config.myDeviceId,
      this.config.relays,
      {
        onRelayStatus: (open, total) => {
          if (!this.remotePeerSessionId) {
            this.events.onStateChange(`Готов к приёму (релеи: ${open}/${total})`);
          }
        },
        onPeerReady: (peerId) => {
          this.remotePeerSessionId = peerId;
          this.events.onStateChange('Входящий запрос P2P, установка канала...');
          this.ensurePeerConnection();
        },
        onPayload: (peerId, payload) => {
          void this.handleSignalingPayload(peerId, payload);
        },
      },
    );
    await this.signaling.start();
  }

  async startClient(
    targetDeviceId: string,
    password: string,
  ): Promise<void> {
    this.connectPassword = password;
    this.clientAuthMode = password.trim().length > 0 ? 'password' : 'prompt';
    this.events.onStateChange('Поиск устройства через распределённые релеи...');

    this.signaling = new NostrSignalingClient(
      'client',
      targetDeviceId,
      this.config.relays,
      {
        onPeerReady: async (peerId) => {
          this.remotePeerSessionId = peerId;
          this.events.onStateChange('Устройство найдено, шифрование WebRTC P2P...');
          this.ensurePeerConnection();
          this.setupClientDataChannels();
          await this.createAndSendOffer();
        },
        onPayload: (peerId, payload) => {
          void this.handleSignalingPayload(peerId, payload);
        },
      },
    );
    await this.signaling.start();
  }

  private ensurePeerConnection(): RTCPeerConnection {
    if (this.pc) return this.pc;

    const pc = new RTCPeerConnection({
      iceServers: this.buildIceServers(),
      iceCandidatePoolSize: 4,
    });
    this.pc = pc;

    pc.onicecandidate = (ev) => {
      if (ev.candidate && this.remotePeerSessionId && this.signaling) {
        void this.signaling.sendEncrypted(this.remotePeerSessionId, {
          type: 'ice',
          candidate: ev.candidate.candidate,
          sdpMid: ev.candidate.sdpMid,
          sdpMLineIndex: ev.candidate.sdpMLineIndex,
        });
      }
    };

    pc.onconnectionstatechange = () => {
      if (this.closed) return;
      const state = pc.connectionState;
      if (state === 'connected') {
        this.events.onStateChange('Прямое P2P-соединение установлено');
        // Zero dependency on relays once P2P DTLS tunnel is up
        this.signaling?.close();
        this.startStatsPolling();
      } else if (state === 'failed' || state === 'disconnected') {
        this.events.onStateChange('P2P-соединение разорвано');
        this.close('Соединение потеряно');
      }
    };

    if (this.role === 'client') {
      const videoTx = pc.addTransceiver('video', { direction: 'recvonly' });
      try {
        const caps = RTCRtpReceiver.getCapabilities?.('video');
        if (caps?.codecs?.length) {
          const h264 = caps.codecs.filter((c) => c.mimeType.toLowerCase() === 'video/h264');
          const rest = caps.codecs.filter((c) => c.mimeType.toLowerCase() !== 'video/h264');
          if (h264.length > 0) {
            videoTx.setCodecPreferences([...h264, ...rest]);
          }
        }
      } catch {
        // ignore if browser does not support setCodecPreferences
      }
      pc.addTransceiver('audio', { direction: 'recvonly' });

      const remoteStream = new MediaStream();
      pc.ontrack = (ev) => {
        remoteStream.addTrack(ev.track);
        this.events.onRemoteStream?.(remoteStream);
      };
    } else {
      pc.ondatachannel = (ev) => {
        this.attachDataChannel(ev.channel);
      };
    }

    return pc;
  }

  private setupClientDataChannels(): void {
    if (!this.pc) return;
    const ctrl = this.pc.createDataChannel('control', { ordered: true });
    const file = this.pc.createDataChannel('file', { ordered: true });
    this.attachDataChannel(ctrl);
    this.attachDataChannel(file);
  }

  private attachDataChannel(channel: RTCDataChannel): void {
    if (channel.label === 'control') {
      this.controlChannel = channel;
      channel.onopen = () => {
        if (this.role === 'client') {
          this.sendControl({
            type: 'auth_hello',
            deviceId: this.config.myDeviceId,
            deviceName: this.config.myDeviceName,
            pubKeySpkiB64: this.config.identity.pubKeySpkiB64,
            authMode: this.clientAuthMode,
          });
        }
      };
      channel.onmessage = (ev) => {
        void this.handleControlMessage(String(ev.data));
      };
    } else if (channel.label === 'file') {
      this.fileChannel = channel;
      channel.binaryType = 'arraybuffer';
      channel.bufferedAmountLowThreshold = 256 * 1024;
      channel.onmessage = (ev) => {
        if (ev.data instanceof ArrayBuffer) {
          void this.handleFileFrame(new Uint8Array(ev.data));
        }
      };
    }
  }

  private async createAndSendOffer(): Promise<void> {
    if (!this.pc || !this.signaling || !this.remotePeerSessionId) return;
    const offer = await this.pc.createOffer();
    await this.pc.setLocalDescription(offer);
    await this.signaling.sendEncrypted(this.remotePeerSessionId, {
      type: 'offer',
      sdp: offer.sdp ?? '',
    });
  }

  private async handleSignalingPayload(peerId: string, payload: SignalingPayload): Promise<void> {
    this.remotePeerSessionId = peerId;
    const pc = this.ensurePeerConnection();

    if (payload.type === 'offer' && this.role === 'host') {
      await pc.setRemoteDescription({ type: 'offer', sdp: payload.sdp });
      for (const c of this.pendingIce) {
        await pc.addIceCandidate(c);
      }
      this.pendingIce = [];
      const answer = await pc.createAnswer();
      await pc.setLocalDescription(answer);
      await this.signaling?.sendEncrypted(peerId, {
        type: 'answer',
        sdp: answer.sdp ?? '',
      });
    } else if (payload.type === 'answer' && this.role === 'client') {
      await pc.setRemoteDescription({ type: 'answer', sdp: payload.sdp });
      for (const c of this.pendingIce) {
        await pc.addIceCandidate(c);
      }
      this.pendingIce = [];
    } else if (payload.type === 'ice') {
      const candidate: RTCIceCandidateInit = {
        candidate: payload.candidate,
        sdpMid: payload.sdpMid,
        sdpMLineIndex: payload.sdpMLineIndex,
      };
      if (pc.remoteDescription) {
        await pc.addIceCandidate(candidate);
      } else {
        this.pendingIce.push(candidate);
      }
    } else if (payload.type === 'bye') {
      this.close(payload.reason || 'Удалённая сторона завершила вызов');
    }
  }

  sendControl(packet: ControlPacket): void {
    if (this.controlChannel && this.controlChannel.readyState === 'open') {
      this.controlChannel.send(JSON.stringify(packet));
    }
  }

  private async handleControlMessage(raw: string): Promise<void> {
    let pkt: ControlPacket;
    try {
      pkt = JSON.parse(raw) as ControlPacket;
    } catch {
      return;
    }

    if (this.role === 'client') {
      await this.handleClientControl(pkt);
    } else {
      await this.handleHostControl(pkt);
    }
  }

  private async handleClientControl(pkt: ControlPacket): Promise<void> {
    if (pkt.type === 'auth_challenge') {
      const nonceBytes = base64ToBytes(pkt.nonceB64);
      this.pendingNonceBytes = nonceBytes;
      const signatureB64 = await signWithIdentity(
        this.config.identity.privKeyPkcs8B64,
        nonceBytes,
      );
      let hmacB64: string | undefined;
      if (this.connectPassword && pkt.saltB64 && pkt.iterations) {
        const verifier = await derivePasswordVerifier(
          this.connectPassword,
          base64ToBytes(pkt.saltB64),
          pkt.iterations,
        );
        hmacB64 = await computeChallengeHmac(verifier, nonceBytes);
      }
      this.sendControl({ type: 'auth_response', hmacB64, signatureB64 });
      return;
    }

    if (pkt.type === 'auth_result') {
      if (pkt.ok) {
        this.events.onAuthenticated?.({
          platform: pkt.platform,
          deviceName: pkt.deviceName,
          screens: pkt.screens,
        });
      } else {
        this.events.onAuthFailed?.(pkt.reason || 'Доступ отклонён');
        this.close(pkt.reason);
      }
      return;
    }

    if (pkt.type === 'clipboard_sync') {
      this.events.onClipboardReceived?.(pkt.text);
      return;
    }

    if (pkt.type === 'file_offer') {
      this.activeTransfers.set(pkt.transferId, {
        name: pkt.name,
        reassembler: new FileReassembler(pkt.transferId, pkt.size, pkt.sha256),
      });
      this.sendControl({ type: 'file_accept', transferId: pkt.transferId, accepted: true });
      return;
    }

    if (pkt.type === 'file_accept') {
      if (pkt.accepted) {
        void this.pumpOutgoingFile(pkt.transferId);
      } else {
        this.outgoingOffers.delete(pkt.transferId);
      }
      return;
    }

    if (pkt.type === 'renegotiate_offer' && this.pc) {
      await this.pc.setRemoteDescription({ type: 'offer', sdp: pkt.sdp });
      const answer = await this.pc.createAnswer();
      await this.pc.setLocalDescription(answer);
      this.sendControl({ type: 'renegotiate_answer', sdp: answer.sdp ?? '' });
      return;
    }

    if (pkt.type === 'session_bye') {
      this.close(pkt.reason || 'Сеанс завершён');
    }
  }

  private async handleHostControl(pkt: ControlPacket): Promise<void> {
    if (pkt.type === 'auth_hello') {
      const rate = hostRateLimiter.isBlocked(pkt.pubKeySpkiB64);
      if (rate.blocked) {
        this.sendControl({
          type: 'auth_result',
          ok: false,
          platform: 'windows',
          reason: `Слишком много неверных попыток. Повторите через ${rate.remainingSec} сек.`,
        });
        return;
      }

      this.hostPeerHello = pkt;
      const nonce = new Uint8Array(32);
      crypto.getRandomValues(nonce);
      this.hostChallengeNonceB64 = bytesToBase64(nonce);

      this.sendControl({
        type: 'auth_challenge',
        nonceB64: this.hostChallengeNonceB64,
        saltB64: this.config.passwordRecord?.saltB64,
        iterations: this.config.passwordRecord?.iterations,
        requirePassword: Boolean(this.config.passwordRecord),
      });
      return;
    }

    if (pkt.type === 'auth_response' && this.hostPeerHello && this.hostChallengeNonceB64) {
      const hello = this.hostPeerHello;
      const sigOk = await verifyIdentitySignature(
        hello.pubKeySpkiB64,
        base64ToBytes(this.hostChallengeNonceB64),
        pkt.signatureB64,
      );
      if (!sigOk) {
        this.sendControl({
          type: 'auth_result',
          ok: false,
          platform: 'windows',
          reason: 'Недействительная подпись ключа устройства',
        });
        return;
      }

      const isTrusted = this.config.trustedPubKeys?.has(hello.pubKeySpkiB64) ?? false;
      let passwordOk = false;
      if (this.config.passwordRecord && pkt.hmacB64) {
        passwordOk = await verifyChallengeResponse(
          this.config.passwordRecord,
          this.hostChallengeNonceB64,
          pkt.hmacB64,
        );
      }

      let granted = false;
      if (isTrusted && (!this.config.passwordRecord || passwordOk || hello.authMode === 'prompt')) {
        granted = true;
      } else if (this.config.passwordRecord && passwordOk) {
        granted = true;
      } else if (this.config.passwordRecord && hello.authMode === 'password') {
        const fail = hostRateLimiter.recordFailure(hello.pubKeySpkiB64);
        this.sendControl({
          type: 'auth_result',
          ok: false,
          platform: 'windows',
          reason: fail.blocked
            ? 'Превышено число попыток. Блокировка на 5 минут.'
            : `Неверный пароль (осталось попыток: ${fail.attemptsLeft})`,
        });
        return;
      } else if (this.events.onAuthPrompt) {
        const fingerprint = await computeKeyFingerprint(hello.pubKeySpkiB64);
        const pairingCode = await computePairingCode(
          this.config.identity.pubKeySpkiB64,
          hello.pubKeySpkiB64,
        );
        const decision = await new Promise<'allow' | 'allow_trust' | 'deny'>((resolve) => {
          this.events.onAuthPrompt?.({
            deviceId: hello.deviceId,
            deviceName: hello.deviceName,
            pubKeySpkiB64: hello.pubKeySpkiB64,
            fingerprint,
            pairingCode,
            resolve,
          });
        });
        granted = decision !== 'deny';
        if (decision === 'allow_trust') {
          this.config.trustedPubKeys?.add(hello.pubKeySpkiB64);
          this.events.onTrustPeerAdded?.({
            pubKeySpkiB64: hello.pubKeySpkiB64,
            fingerprint,
            deviceName: hello.deviceName,
            deviceId: hello.deviceId,
            addedAt: Date.now(),
          });
        }
      }

      if (!granted) {
        this.sendControl({
          type: 'auth_result',
          ok: false,
          platform: 'windows',
          reason: 'Пользователь отклонил запрос подключения',
        });
        this.close('Отклонено пользователем');
        return;
      }

      hostRateLimiter.recordSuccess(hello.pubKeySpkiB64);
      this.hostAuthenticated = true;
      await window.directDeskApi.setHostSessionAuthorized(true);
      await this.startHostMediaCapture();

      const screens = await window.directDeskApi.getScreens();
      this.sendControl({
        type: 'auth_result',
        ok: true,
        platform: 'windows',
        deviceName: this.config.myDeviceName,
        screens,
      });
      this.events.onAuthenticated?.({
        platform: 'windows',
        deviceName: hello.deviceName,
        screens,
      });
      return;
    }

    if (!this.hostAuthenticated) return;

    if (
      pkt.type === 'mouse_move' ||
      pkt.type === 'mouse_button' ||
      pkt.type === 'mouse_wheel' ||
      pkt.type === 'key_event' ||
      pkt.type === 'text_input'
    ) {
      window.directDeskApi.sendControlInput(pkt);
      return;
    }

    if (pkt.type === 'select_screen') {
      await window.directDeskApi.selectScreen(pkt.screenId);
      await this.switchHostScreenTrack();
      return;
    }

    if (pkt.type === 'set_stream_config') {
      this.hostStreamPreset = pkt.preset;
      await this.applyHostStreamConfig(pkt.preset, pkt.maxFps ?? 60);
      return;
    }

    if (pkt.type === 'clipboard_sync') {
      await window.directDeskApi.writeClipboard(pkt.text);
      this.events.onClipboardReceived?.(pkt.text);
      return;
    }

    if (pkt.type === 'file_offer') {
      this.activeTransfers.set(pkt.transferId, {
        name: pkt.name,
        reassembler: new FileReassembler(pkt.transferId, pkt.size, pkt.sha256),
      });
      this.sendControl({ type: 'file_accept', transferId: pkt.transferId, accepted: true });
      return;
    }

    if (pkt.type === 'file_accept') {
      if (pkt.accepted) {
        void this.pumpOutgoingFile(pkt.transferId);
      } else {
        this.outgoingOffers.delete(pkt.transferId);
      }
      return;
    }

    if (pkt.type === 'renegotiate_answer' && this.pc) {
      await this.pc.setRemoteDescription({ type: 'answer', sdp: pkt.sdp });
      return;
    }

    if (pkt.type === 'session_bye') {
      this.close(pkt.reason || 'Удалённый пользователь отключился');
    }
  }

  sendStreamConfig(preset: StreamResolutionPreset, maxFps = 60): void {
    this.sendControl({ type: 'set_stream_config', preset, maxFps });
  }

  private async captureDisplayStream(): Promise<MediaStream> {
    return await navigator.mediaDevices.getDisplayMedia({
      video: {
        frameRate: { ideal: 60, max: 60 },
      },
      audio: true,
    });
  }

  private async applyHostStreamConfig(
    preset: StreamResolutionPreset,
    maxFps = 60,
  ): Promise<void> {
    if (!this.pc) return;
    const videoSender = this.pc.getSenders().find((s) => s.track?.kind === 'video');
    const track = videoSender?.track;
    if (!videoSender || !track) return;

    const settings = track.getSettings();
    const natW = this.hostNativeWidth || settings.width || 1920;
    const natH = this.hostNativeHeight || settings.height || 1080;

    let maxHeight: number | null;
    let maxBitrate: number;
    let degradation: RTCDegradationPreference;
    switch (preset) {
      case '720p':
        maxHeight = 720;
        maxBitrate = 4_000_000;
        degradation = 'maintain-framerate';
        break;
      case '1080p':
        maxHeight = 1080;
        maxBitrate = 8_000_000;
        degradation = 'balanced';
        break;
      case '1440p':
        maxHeight = 1440;
        maxBitrate = 12_000_000;
        degradation = 'balanced';
        break;
      case 'original':
        maxHeight = null;
        maxBitrate = 16_000_000;
        degradation = 'maintain-resolution';
        break;
      case 'auto':
      default:
        maxHeight = 1440;
        maxBitrate = 8_000_000;
        degradation = 'balanced';
        break;
    }

    const targetH = maxHeight && natH > maxHeight ? maxHeight : natH;
    const targetW = Math.max(320, Math.round(((natW * targetH) / natH) / 2) * 2);

    try {
      await track.applyConstraints({
        width: { ideal: targetW },
        height: { ideal: targetH },
        frameRate: { ideal: maxFps, max: maxFps },
      });
    } catch {
      // ignore if display track refuses live constraints; scaleResolutionDownBy handles fallback
    }

    const afterH = track.getSettings().height ?? natH;
    const scaleDown = afterH > targetH + 16 ? Math.max(1, afterH / targetH) : 1;

    try {
      const params = videoSender.getParameters();
      params.degradationPreference = degradation;
      if (params.encodings && params.encodings.length > 0) {
        params.encodings[0].maxBitrate = maxBitrate;
        params.encodings[0].maxFramerate = maxFps;
        params.encodings[0].scaleResolutionDownBy = scaleDown;
        await videoSender.setParameters(params);
      }
    } catch {
      // ignore if driver doesn't support tuning
    }
  }

  private async startHostMediaCapture(): Promise<void> {
    if (!this.pc) return;
    const stream = await this.captureDisplayStream();
    this.localStream = stream;
    for (const track of stream.getTracks()) {
      this.pc.addTrack(track, stream);
      if (track.kind === 'video') {
        const s = track.getSettings();
        this.hostNativeWidth = s.width ?? 1920;
        this.hostNativeHeight = s.height ?? 1080;
      }
    }
    await this.applyHostStreamConfig(this.hostStreamPreset, 60);
    // Renegotiate over the already-open encrypted control channel
    const offer = await this.pc.createOffer();
    await this.pc.setLocalDescription(offer);
    this.sendControl({ type: 'renegotiate_offer', sdp: offer.sdp ?? '' });
  }

  private async switchHostScreenTrack(): Promise<void> {
    if (!this.pc) return;
    const newStream = await this.captureDisplayStream();
    const newVideo = newStream.getVideoTracks()[0];
    if (newVideo) {
      const s = newVideo.getSettings();
      this.hostNativeWidth = s.width ?? 1920;
      this.hostNativeHeight = s.height ?? 1080;
      const videoSender = this.pc.getSenders().find((s) => s.track?.kind === 'video');
      if (videoSender) {
        await videoSender.replaceTrack(newVideo);
      }
      this.localStream?.getVideoTracks().forEach((t) => t.stop());
      this.localStream = newStream;
      await this.applyHostStreamConfig(this.hostStreamPreset, 60);
    }
  }

  async sendFile(name: string, bytes: Uint8Array): Promise<void> {
    const transferId = crypto.randomUUID();
    const sha256 = bytesToHex(await sha256Bytes(bytes));
    this.outgoingOffers.set(transferId, { name, bytes });
    this.sendControl({
      type: 'file_offer',
      transferId,
      name,
      size: bytes.length,
      sha256,
    });
    this.events.onFileProgress?.({
      transferId,
      name,
      direction: 'send',
      progress: 0,
    });
  }

  private async pumpOutgoingFile(transferId: string): Promise<void> {
    const item = this.outgoingOffers.get(transferId);
    if (!item || !this.fileChannel || this.fileChannel.readyState !== 'open') return;
    this.outgoingOffers.delete(transferId);

    for await (const { frame, offset, totalSize } of chunkBytesForTransfer(
      transferId,
      item.bytes,
      FILE_CHUNK_SIZE,
    )) {
      if (this.closed || this.fileChannel.readyState !== 'open') break;
      if (this.fileChannel.bufferedAmount > 1024 * 1024) {
        await new Promise<void>((res) => {
          const ch = this.fileChannel!;
          const handler = () => {
            ch.removeEventListener('bufferedamountlow', handler);
            res();
          };
          ch.addEventListener('bufferedamountlow', handler);
        });
      }
      this.fileChannel.send(new Uint8Array(frame));
      this.events.onFileProgress?.({
        transferId,
        name: item.name,
        direction: 'send',
        progress: totalSize > 0 ? offset / totalSize : 1,
      });
    }
  }

  private async handleFileFrame(frameBytes: Uint8Array): Promise<void> {
    const { header, payload } = decodeFileFrame(frameBytes);
    const active = this.activeTransfers.get(header.transferId);
    if (!active) return;
    const { done, progress } = active.reassembler.addFrame(header, payload);
    this.events.onFileProgress?.({
      transferId: header.transferId,
      name: active.name,
      direction: 'receive',
      progress,
    });
    if (done) {
      const fullBytes = await active.reassembler.finalize();
      this.activeTransfers.delete(header.transferId);
      const savedPath = await window.directDeskApi.saveReceivedFile(active.name, fullBytes);
      this.events.onFileProgress?.({
        transferId: header.transferId,
        name: active.name,
        direction: 'receive',
        progress: 1,
        savedPath,
      });
    }
  }

  private startStatsPolling(): void {
    if (this.statsTimer) clearInterval(this.statsTimer);
    this.statsTimer = setInterval(async () => {
      if (!this.pc || this.closed) return;
      try {
        const report = await this.pc.getStats();
        let rttMs = 0;
        let fps = 0;
        let bytesRecv = 0;
        report.forEach((stat) => {
          if (stat.type === 'candidate-pair' && stat.state === 'succeeded') {
            rttMs = Math.round((stat.currentRoundTripTime ?? 0) * 1000);
          }
          if (stat.type === 'inbound-rtp' && stat.kind === 'video') {
            fps = Math.round(stat.framesPerSecond ?? 0);
            bytesRecv = stat.bytesReceived ?? 0;
          }
        });
        const now = Date.now();
        let bitrateKbps = 0;
        if (this.lastStatsTs > 0 && bytesRecv >= this.lastBytesRecv) {
          const dtSec = (now - this.lastStatsTs) / 1000;
          if (dtSec > 0) {
            bitrateKbps = Math.round(((bytesRecv - this.lastBytesRecv) * 8) / 1000 / dtSec);
          }
        }
        this.lastBytesRecv = bytesRecv;
        this.lastStatsTs = now;
        this.events.onStats?.({ rttMs, fps, bitrateKbps });
      } catch {
        // ignore stats errors
      }
    }, 1500);
  }

  close(reason?: string): void {
    if (this.closed) return;
    this.closed = true;
    if (this.role === 'host') {
      void window.directDeskApi.setHostSessionAuthorized(false);
    }
    try {
      this.sendControl({ type: 'session_bye', reason });
    } catch {
      // ignore
    }
    if (this.statsTimer) {
      clearInterval(this.statsTimer);
      this.statsTimer = null;
    }
    this.localStream?.getTracks().forEach((t) => t.stop());
    this.localStream = null;
    this.controlChannel?.close();
    this.fileChannel?.close();
    this.pc?.close();
    this.pc = null;
    this.signaling?.close();
    this.signaling = null;
    this.events.onClosed?.(reason);
  }
}
