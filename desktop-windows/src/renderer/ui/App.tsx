import React, { useEffect, useRef, useState } from 'react';
import {
  AndroidNavAction,
  DEFAULT_RELAYS,
  PlatformKind,
  ScreenInfo,
} from '../../../../protocol/messages';
import type { AppConfig, SavedContact } from '../../main/preload';
import {
  computeKeyFingerprint,
  createPasswordRecord,
  formatDeviceId,
  generateIdentityKeyPair,
  isValidDeviceId,
  normalizeDeviceId,
} from '../../shared/crypto';
import {
  isRtlLanguage,
  resolveLanguage,
  SUPPORTED_LANGUAGES,
  t,
  TranslationKey,
} from '../../shared/i18n';
import type { UpdateCandidate } from '../../shared/semver';
import { IncomingAuthPrompt, PeerSessionController } from '../webrtc/peerSession';

export function App() {
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [lang, setLang] = useState<string>(() => resolveLanguage(null));
  const [fingerprint, setFingerprint] = useState('');
  const [hostStatus, setHostStatus] = useState('');
  const [hostConnectedPeer, setHostConnectedPeer] = useState<string | null>(null);
  const [authPrompt, setAuthPrompt] = useState<IncomingAuthPrompt | null>(null);

  const tr = (key: TranslationKey, vars?: Record<string, string | number>) => t(lang, key, vars);

  // Client connect state
  const [targetCode, setTargetCode] = useState('');
  const [targetPassword, setTargetPassword] = useState('');
  const [contactLabel, setContactLabel] = useState('');
  const [clientState, setClientState] = useState<string | null>(null);
  const [viewerInfo, setViewerInfo] = useState<{
    platform: PlatformKind;
    deviceName?: string;
    screens?: ScreenInfo[];
  } | null>(null);
  const [stats, setStats] = useState({ rttMs: 0, fps: 0, bitrateKbps: 0 });
  const [mutedAudio, setMutedAudio] = useState(false);
  const [androidText, setAndroidText] = useState('');
  const [fileStatus, setFileStatus] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  // Settings / Password modals
  const [showSettings, setShowSettings] = useState(false);
  const [newPassword, setNewPassword] = useState('');
  const [turnUrl, setTurnUrl] = useState('');
  const [turnUser, setTurnUser] = useState('');
  const [turnPass, setTurnPass] = useState('');
  const [relaysText, setRelaysText] = useState(DEFAULT_RELAYS.join('\n'));
  const [updateUrl, setUpdateUrl] = useState('');
  const [availableUpdate, setAvailableUpdate] = useState<UpdateCandidate | null>(null);
  const [updateProgress, setUpdateProgress] = useState<number | null>(null);

  const hostSessionRef = useRef<PeerSessionController | null>(null);
  const clientSessionRef = useRef<PeerSessionController | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const viewerStageRef = useRef<HTMLDivElement | null>(null);
  const touchStartRef = useRef<{ xNorm: number; yNorm: number; ts: number } | null>(null);

  const showToast = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 4000);
  };

  useEffect(() => {
    document.documentElement.lang = lang;
    document.documentElement.dir = isRtlLanguage(lang) ? 'rtl' : 'ltr';
  }, [lang]);

  useEffect(() => {
    void (async () => {
      let loaded = await window.directDeskApi.loadConfig();
      if (!loaded.identity) {
        const identity = await generateIdentityKeyPair();
        loaded = await window.directDeskApi.saveConfig({ identity });
      }
      setConfig(loaded);
      setLang(resolveLanguage(loaded.language));
      setFingerprint(await computeKeyFingerprint(loaded.identity!.pubKeySpkiB64));
      setTurnUrl(loaded.turnConfig?.urls ?? '');
      setTurnUser(loaded.turnConfig?.username ?? '');
      setTurnPass(loaded.turnConfig?.credential ?? '');
      setRelaysText((loaded.relays?.length ? loaded.relays : [...DEFAULT_RELAYS]).join('\n'));
      setUpdateUrl(loaded.updateUrl ?? '');
    })();
  }, []);

  useEffect(() => {
    const offProgress = window.directDeskApi.onUpdateProgress((pct) => {
      setUpdateProgress(pct);
    });
    const timer = setTimeout(() => {
      void window.directDeskApi
        .checkForUpdates()
        .then((res) => {
          if (res.available) setAvailableUpdate(res);
        })
        .catch(() => {});
    }, 3000);
    return () => {
      clearTimeout(timer);
      offProgress();
    };
  }, []);

  useEffect(() => {
    const off = window.directDeskApi.onEmergencyStop(() => {
      hostSessionRef.current?.close('Ctrl+Alt+Shift+Esc');
      setHostConnectedPeer(null);
      showToast(t(lang, 'toastEmergencyStop'));
    });
    return off;
  }, [lang]);

  // Keep Host listener active when config is loaded
  useEffect(() => {
    if (!config || !config.identity) return;
    const trustedSet = new Set(config.trustedPeers.map((p) => p.pubKeySpkiB64));

    const startListener = () => {
      const ctrl = new PeerSessionController(
        'host',
        {
          myDeviceId: config.deviceId,
          myDeviceName: config.deviceName,
          identity: config.identity!,
          relays: config.relays?.length ? config.relays : [...DEFAULT_RELAYS],
          turnConfig: config.turnConfig,
          passwordRecord: config.passwordRecord,
          trustedPubKeys: trustedSet,
        },
        {
          onStateChange: (s) => setHostStatus(s),
          onAuthPrompt: (prompt) => setAuthPrompt(prompt),
          onTrustPeerAdded: async (peer) => {
            const updated = await window.directDeskApi.saveConfig({
              trustedPeers: [...config.trustedPeers, peer],
            });
            setConfig(updated);
          },
          onAuthenticated: (info) => {
            setHostConnectedPeer(info.deviceName || 'Peer');
          },
          onFileProgress: (f) => {
            if (f.savedPath) {
              showToast(t(lang, 'fileSaved', { path: f.savedPath }));
            }
          },
          onClosed: () => {
            setHostConnectedPeer(null);
            setAuthPrompt(null);
            setTimeout(() => {
              if (hostSessionRef.current === ctrl) {
                startListener();
              }
            }, 800);
          },
        },
      );
      hostSessionRef.current = ctrl;
      void ctrl.startHost();
    };

    startListener();
    return () => {
      hostSessionRef.current?.close();
      hostSessionRef.current = null;
    };
  }, [config?.deviceId, config?.passwordRecord, config?.trustedPeers.length, config?.turnConfig?.urls]);

  const handleLanguageChange = async (nextLang: string) => {
    setLang(nextLang);
    if (config) {
      const updated = await window.directDeskApi.saveConfig({ language: nextLang });
      setConfig(updated);
    }
  };

  const handleConnect = async (overrideCode?: string) => {
    if (!config || !config.identity) return;
    const code = normalizeDeviceId(overrideCode ?? targetCode);
    if (!isValidDeviceId(code)) {
      showToast(tr('toastInvalidCode'));
      return;
    }
    if (code === config.deviceId) {
      showToast(tr('toastSelfConnect'));
      return;
    }

    clientSessionRef.current?.close();
    setClientState(tr('stateSearching'));
    setViewerInfo(null);

    const ctrl = new PeerSessionController(
      'client',
      {
        myDeviceId: config.deviceId,
        myDeviceName: config.deviceName,
        identity: config.identity,
        relays: config.relays?.length ? config.relays : [...DEFAULT_RELAYS],
        turnConfig: config.turnConfig,
      },
      {
        onStateChange: (s) => setClientState(s),
        onRemoteStream: (stream) => {
          if (videoRef.current) {
            videoRef.current.srcObject = stream;
            void videoRef.current.play().catch(() => {});
          }
        },
        onAuthenticated: async (info) => {
          setViewerInfo(info);
          const label = contactLabel.trim() || info.deviceName || formatDeviceId(code);
          const existing = config.contacts.filter((c) => c.deviceId !== code);
          const nextContacts: SavedContact[] = [
            { deviceId: code, label, platform: info.platform, lastSeenAt: Date.now() },
            ...existing,
          ].slice(0, 15);
          const updated = await window.directDeskApi.saveConfig({ contacts: nextContacts });
          setConfig(updated);
        },
        onAuthFailed: (reason) => {
          showToast(reason);
          setClientState(null);
        },
        onClipboardReceived: async (text) => {
          await window.directDeskApi.writeClipboard(text);
          showToast(tr('toastClipboardSynced'));
        },
        onFileProgress: (f) => {
          const pct = Math.round(f.progress * 100);
          setFileStatus(
            f.savedPath
              ? tr('fileSaved', { path: f.savedPath })
              : `${f.direction === 'send' ? tr('fileSending') : tr('fileReceiving')} ${f.name}: ${pct}%`,
          );
          if (pct >= 100) setTimeout(() => setFileStatus(null), 5000);
        },
        onStats: (st) => setStats(st),
        onClosed: (reason) => {
          setViewerInfo(null);
          setClientState(null);
          if (reason) showToast(reason);
        },
      },
    );
    clientSessionRef.current = ctrl;
    await ctrl.startClient(code, targetPassword);
  };

  const handleSavePassword = async () => {
    if (!newPassword.trim()) {
      const updated = await window.directDeskApi.saveConfig({ passwordRecord: null });
      setConfig(updated);
      showToast(tr('toastPasswordDisabled'));
      return;
    }
    const record = await createPasswordRecord(newPassword.trim());
    const updated = await window.directDeskApi.saveConfig({ passwordRecord: record });
    setConfig(updated);
    setNewPassword('');
    showToast(tr('toastPasswordSaved'));
  };

  const handleSaveNetworkSettings = async () => {
    const relays = relaysText
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter((s) => s.startsWith('wss://'));
    const turnConfig = turnUrl.trim()
      ? { urls: turnUrl.trim(), username: turnUser.trim(), credential: turnPass.trim() }
      : null;
    const updated = await window.directDeskApi.saveConfig({
      relays: relays.length ? relays : [...DEFAULT_RELAYS],
      turnConfig,
      updateUrl: updateUrl.trim() || undefined,
    });
    setConfig(updated);
    setShowSettings(false);
    showToast(tr('toastNetworkUpdated'));
  };

  const handleManualUpdateCheck = async () => {
    showToast(tr('updateChecking'));
    try {
      const res = await window.directDeskApi.checkForUpdates(updateUrl.trim() || undefined);
      if (res.available) {
        setShowSettings(false);
        setAvailableUpdate(res);
      } else {
        showToast(tr('updateUpToDate', { version: res.currentVersion }));
      }
    } catch (e) {
      showToast(tr('updateError', { err: e instanceof Error ? e.message : String(e) }));
    }
  };

  const handleInstallUpdate = async () => {
    if (!availableUpdate) return;
    setUpdateProgress(0);
    try {
      await window.directDeskApi.installUpdate(availableUpdate);
    } catch (e) {
      setUpdateProgress(null);
      showToast(tr('updateError', { err: e instanceof Error ? e.message : String(e) }));
    }
  };

  const computeNormPos = (e: React.MouseEvent<HTMLVideoElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const xNorm = Math.max(0, Math.min(1, (e.clientX - rect.left) / Math.max(1, rect.width)));
    const yNorm = Math.max(0, Math.min(1, (e.clientY - rect.top) / Math.max(1, rect.height)));
    return { xNorm, yNorm };
  };

  const isAndroidRemote =
    viewerInfo?.platform === 'android' || viewerInfo?.platform === 'android_tv';

  const handleVideoMouseDown = (e: React.MouseEvent<HTMLVideoElement>) => {
    e.currentTarget.focus();
    const pos = computeNormPos(e);
    if (isAndroidRemote) {
      touchStartRef.current = { ...pos, ts: Date.now() };
      return;
    }
    const btn = e.button === 2 ? 'right' : e.button === 1 ? 'middle' : 'left';
    clientSessionRef.current?.sendControl({
      type: 'mouse_button',
      button: btn,
      down: true,
      ...pos,
    });
  };

  const handleVideoMouseUp = (e: React.MouseEvent<HTMLVideoElement>) => {
    const pos = computeNormPos(e);
    if (isAndroidRemote) {
      const start = touchStartRef.current;
      touchStartRef.current = null;
      if (!start) return;
      const dist = Math.hypot(pos.xNorm - start.xNorm, pos.yNorm - start.yNorm);
      const elapsed = Date.now() - start.ts;
      if (dist > 0.025) {
        clientSessionRef.current?.sendControl({
          type: 'touch_gesture',
          action: 'swipe',
          points: [
            { xNorm: start.xNorm, yNorm: start.yNorm },
            { xNorm: pos.xNorm, yNorm: pos.yNorm },
          ],
          durationMs: Math.max(180, Math.min(800, elapsed)),
        });
      } else {
        clientSessionRef.current?.sendControl({
          type: 'touch_gesture',
          action: elapsed > 550 ? 'long_press' : 'tap',
          points: [pos],
          durationMs: elapsed > 550 ? 650 : 60,
        });
      }
      return;
    }
    const btn = e.button === 2 ? 'right' : e.button === 1 ? 'middle' : 'left';
    clientSessionRef.current?.sendControl({
      type: 'mouse_button',
      button: btn,
      down: false,
      ...pos,
    });
  };

  const handleVideoMouseMove = (e: React.MouseEvent<HTMLVideoElement>) => {
    if (isAndroidRemote) return;
    const pos = computeNormPos(e);
    clientSessionRef.current?.sendControl({ type: 'mouse_move', ...pos });
  };

  const handleVideoWheel = (e: React.WheelEvent<HTMLVideoElement>) => {
    if (isAndroidRemote) {
      const dy = e.deltaY > 0 ? -0.22 : 0.22;
      clientSessionRef.current?.sendControl({
        type: 'touch_gesture',
        action: 'swipe',
        points: [
          { xNorm: 0.5, yNorm: 0.5 - dy },
          { xNorm: 0.5, yNorm: 0.5 + dy },
        ],
        durationMs: 220,
      });
      return;
    }
    clientSessionRef.current?.sendControl({
      type: 'mouse_wheel',
      deltaX: e.deltaX,
      deltaY: e.deltaY,
    });
  };

  const handleVideoKey = (down: boolean) => (e: React.KeyboardEvent<HTMLVideoElement>) => {
    e.preventDefault();
    if (isAndroidRemote) {
      if (!down) return;
      const navMap: Record<string, AndroidNavAction> = {
        ArrowUp: 'DPAD_UP',
        ArrowDown: 'DPAD_DOWN',
        ArrowLeft: 'DPAD_LEFT',
        ArrowRight: 'DPAD_RIGHT',
        Enter: 'DPAD_CENTER',
        Escape: 'BACK',
        Backspace: 'BACK',
        Home: 'HOME',
      };
      const action = navMap[e.key];
      if (action) {
        clientSessionRef.current?.sendControl({ type: 'android_nav', action });
      } else if (e.key.length === 1 && !e.ctrlKey && !e.altKey) {
        clientSessionRef.current?.sendControl({ type: 'text_input', text: e.key });
      }
      return;
    }

    clientSessionRef.current?.sendControl({
      type: 'key_event',
      code: e.code,
      key: e.key,
      down,
      ctrl: e.ctrlKey,
      alt: e.altKey,
      shift: e.shiftKey,
      meta: e.metaKey,
    });
  };

  const sendAndroidNav = (action: AndroidNavAction) => {
    clientSessionRef.current?.sendControl({ type: 'android_nav', action });
  };

  const handleSendFile = async () => {
    const file = await window.directDeskApi.pickFileToSend();
    if (!file) return;
    await clientSessionRef.current?.sendFile(file.name, file.data);
  };

  const handleSyncClipboard = async () => {
    const text = await window.directDeskApi.readClipboard();
    if (text) {
      clientSessionRef.current?.sendControl({ type: 'clipboard_sync', text });
      showToast(tr('toastClipboardSent'));
    }
  };

  if (viewerInfo || clientState) {
    return (
      <div className="viewer-shell" ref={viewerStageRef}>
        <div className="viewer-toolbar">
          <div className="row">
            <span className="pill ok">{tr('pillEncrypted')}</span>
            <strong>{viewerInfo?.deviceName || formatDeviceId(targetCode)}</strong>
            {viewerInfo && (
              <span className="muted">
                {stats.fps} FPS • {stats.rttMs} ms • {stats.bitrateKbps} kbps
              </span>
            )}
            {fileStatus && <span className="pill warn">{fileStatus}</span>}
          </div>
          <div className="row">
            {viewerInfo?.screens && viewerInfo.screens.length > 1 && (
              <select
                className="select"
                style={{ width: 'auto', padding: '6px 10px' }}
                onChange={(e) =>
                  clientSessionRef.current?.sendControl({
                    type: 'select_screen',
                    screenId: e.target.value,
                  })
                }
              >
                {viewerInfo.screens.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                  </option>
                ))}
              </select>
            )}
            <button className="btn sm" onClick={() => setMutedAudio((m) => !m)}>
              {mutedAudio ? tr('btnSoundOff') : tr('btnSoundOn')}
            </button>
            <button className="btn sm" onClick={handleSyncClipboard}>
              {tr('btnSendClipboard')}
            </button>
            <button className="btn sm" onClick={handleSendFile}>
              {tr('btnSendFile')}
            </button>
            <button
              className="btn sm"
              onClick={() => {
                if (document.fullscreenElement) {
                  void document.exitFullscreen();
                } else {
                  void viewerStageRef.current?.requestFullscreen();
                }
              }}
            >
              {tr('btnFullscreen')}
            </button>
            <button
              className="btn sm danger"
              onClick={() => clientSessionRef.current?.close(tr('btnDisconnect'))}
            >
              {tr('btnDisconnect')}
            </button>
          </div>
        </div>

        <div className="viewer-stage">
          {!viewerInfo && (
            <div style={{ textAlign: 'center', padding: 32 }}>
              <h3>{clientState}</h3>
              <p className="muted">{tr('connectingSubtext')}</p>
            </div>
          )}
          <video
            ref={videoRef}
            className="remote-video"
            style={{ display: viewerInfo ? 'block' : 'none' }}
            autoPlay
            playsInline
            muted={mutedAudio}
            tabIndex={0}
            onContextMenu={(e) => e.preventDefault()}
            onMouseDown={handleVideoMouseDown}
            onMouseUp={handleVideoMouseUp}
            onMouseMove={handleVideoMouseMove}
            onWheel={handleVideoWheel}
            onKeyDown={handleVideoKey(true)}
            onKeyUp={handleVideoKey(false)}
          />
        </div>

        {isAndroidRemote && (
          <div className="android-bar">
            <button className="btn sm" onClick={() => sendAndroidNav('BACK')}>
              {tr('navBack')}
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('HOME')}>
              {tr('navHome')}
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('RECENTS')}>
              {tr('navRecents')}
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('NOTIFICATIONS')}>
              {tr('navNotifications')}
            </button>
            <span className="muted">{tr('tvRemoteLabel')}</span>
            <button className="btn sm" onClick={() => sendAndroidNav('DPAD_LEFT')}>
              ←
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('DPAD_UP')}>
              ↑
            </button>
            <button className="btn sm primary" onClick={() => sendAndroidNav('DPAD_CENTER')}>
              OK
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('DPAD_DOWN')}>
              ↓
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('DPAD_RIGHT')}>
              →
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('VOL_DOWN')}>
              🔉-
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('VOL_UP')}>
              🔊+
            </button>
            <div className="row" style={{ marginLeft: 'auto' }}>
              <input
                className="input"
                style={{ width: 220, padding: '6px 10px' }}
                placeholder={tr('androidTextPlaceholder')}
                value={androidText}
                onChange={(e) => setAndroidText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && androidText) {
                    clientSessionRef.current?.sendControl({
                      type: 'text_input',
                      text: androidText,
                    });
                    setAndroidText('');
                  }
                }}
              />
              <button
                className="btn sm primary"
                onClick={() => {
                  if (!androidText) return;
                  clientSessionRef.current?.sendControl({
                    type: 'text_input',
                    text: androidText,
                  });
                  setAndroidText('');
                }}
              >
                {tr('btnSend')}
              </button>
            </div>
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <div className="brand-badge" style={{ background: 'linear-gradient(135deg, #0b1222, #18274a)', border: '1px solid rgba(96,165,250,0.35)' }}>
            <svg width="24" height="24" viewBox="0 0 108 108" fill="none" aria-hidden="true">
              <path d="M22 22 L39 39" stroke="#38BDF8" strokeWidth="8" strokeLinecap="round" />
              <polygon points="45,45 31,43 43,31" fill="#38BDF8" />
              <path d="M86 22 L69 39" stroke="#38BDF8" strokeWidth="8" strokeLinecap="round" />
              <polygon points="63,45 65,31 77,43" fill="#38BDF8" />
              <path d="M86 86 L69 69" stroke="#3B82F6" strokeWidth="8" strokeLinecap="round" />
              <polygon points="63,63 77,65 65,77" fill="#3B82F6" />
              <path d="M22 86 L39 69" stroke="#3B82F6" strokeWidth="8" strokeLinecap="round" />
              <polygon points="45,63 43,77 31,65" fill="#3B82F6" />
              <circle cx="54" cy="54" r="9" fill="#10B981" />
              <circle cx="54" cy="54" r="4.2" fill="#D1FAE5" />
            </svg>
          </div>
          <span>DirectDesk P2P</span>
          <span className="pill ok">{tr('badgeServerless')}</span>
        </div>
        <div className="row">
          {toast && <span className="pill warn">{toast}</span>}
          <select
            className="select"
            style={{ width: 'auto', padding: '6px 10px', fontSize: 13 }}
            value={lang}
            aria-label="Language"
            onChange={(e) => void handleLanguageChange(e.target.value)}
          >
            {SUPPORTED_LANGUAGES.map((l) => (
              <option key={l.code} value={l.code}>
                🌐 {l.nativeName}
              </option>
            ))}
          </select>
          <button className="btn sm" onClick={() => setShowSettings(true)}>
            {tr('btnNetworkSettings')}
          </button>
        </div>
      </header>

      {hostConnectedPeer && (
        <div className="host-active-banner">
          <div>
            <strong>{tr('hostActiveSession', { peer: hostConnectedPeer })}</strong>{' '}
            <span className="muted">{tr('emergencyStopHint')}</span>
          </div>
          <button
            className="btn danger sm"
            onClick={() => hostSessionRef.current?.close(tr('btnEndSession'))}
          >
            {tr('btnEndSession')}
          </button>
        </div>
      )}

      <main className="main-grid">
        <section className="card">
          <div className="row" style={{ justifyContent: 'space-between' }}>
            <h2>{tr('thisDeviceWindows')}</h2>
            <span className="pill">{hostStatus || tr('stateInit')}</span>
          </div>

          <div className="device-code-box">
            <div>
              <div className="muted">{tr('yourCodeHint')}</div>
              <div className="device-code">
                {config ? formatDeviceId(config.deviceId) : '...'}
              </div>
              <div className="muted">{tr('keyFingerprint', { fp: fingerprint || '...' })}</div>
            </div>
            <button
              className="btn"
              onClick={async () => {
                if (!config) return;
                await window.directDeskApi.writeClipboard(config.deviceId);
                showToast(tr('toastCodeCopied'));
              }}
            >
              {tr('btnCopy')}
            </button>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div className="muted">
              {tr('permanentPasswordLabel')}{' '}
              <strong>{config?.passwordRecord ? tr('passwordSet') : tr('passwordNotSet')}</strong>
            </div>
            <div className="row">
              <input
                type="password"
                className="input"
                placeholder={tr('passwordPlaceholder')}
                value={newPassword}
                onChange={(e) => setNewPassword(e.target.value)}
              />
              <button className="btn" onClick={handleSavePassword}>
                {tr('btnSave')}
              </button>
            </div>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div className="muted">
              {tr('trustedDevicesCount', { count: config?.trustedPeers.length ?? 0 })}
            </div>
            {config?.trustedPeers.map((peer) => (
              <div key={peer.pubKeySpkiB64} className="list-item">
                <div>
                  <div>
                    <strong>{peer.deviceName}</strong> ({formatDeviceId(peer.deviceId)})
                  </div>
                  <div className="muted">{tr('keyLabel', { fp: peer.fingerprint })}</div>
                </div>
                <button
                  className="btn sm danger"
                  onClick={async () => {
                    const updated = await window.directDeskApi.saveConfig({
                      trustedPeers: config.trustedPeers.filter(
                        (p) => p.pubKeySpkiB64 !== peer.pubKeySpkiB64,
                      ),
                    });
                    setConfig(updated);
                  }}
                >
                  {tr('btnDelete')}
                </button>
              </div>
            ))}
          </div>
        </section>

        <section className="card">
          <h2>{tr('connectTitle')}</h2>
          <input
            className="input code-input"
            placeholder={tr('codeInputPlaceholder')}
            value={targetCode}
            onChange={(e) => setTargetCode(e.target.value)}
          />
          <div className="row">
            <input
              type="password"
              className="input"
              placeholder={tr('targetPasswordPlaceholder')}
              value={targetPassword}
              onChange={(e) => setTargetPassword(e.target.value)}
            />
            <input
              className="input"
              placeholder={tr('contactLabelPlaceholder')}
              value={contactLabel}
              onChange={(e) => setContactLabel(e.target.value)}
            />
          </div>
          <button className="btn primary" onClick={() => void handleConnect()}>
            {tr('btnConnectP2P')}
          </button>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 8, marginTop: 6 }}>
            <div className="muted">{tr('recentDevices')}</div>
            {(!config || config.contacts.length === 0) && (
              <div className="muted">{tr('recentEmpty')}</div>
            )}
            {config?.contacts.map((c) => (
              <div key={c.deviceId} className="list-item">
                <div>
                  <div>
                    <strong>{c.label}</strong>{' '}
                    <span className="pill">{c.platform ?? 'p2p'}</span>
                  </div>
                  <div className="muted">{formatDeviceId(c.deviceId)}</div>
                </div>
                <button
                  className="btn sm primary"
                  onClick={() => {
                    setTargetCode(formatDeviceId(c.deviceId));
                    void handleConnect(c.deviceId);
                  }}
                >
                  {tr('btnEnter')}
                </button>
              </div>
            ))}
          </div>
        </section>
      </main>

      {authPrompt && (
        <div className="modal-backdrop">
          <div className="modal">
            <h2 style={{ margin: 0 }}>{tr('incomingTitle')}</h2>
            <div>
              {tr('incomingBody', {
                name: authPrompt.deviceName,
                id: formatDeviceId(authPrompt.deviceId),
              })}
            </div>
            <div className="list-item">
              <div>
                <div className="muted">{tr('securityCodeLabel')}</div>
                <strong style={{ fontSize: 22, letterSpacing: 3 }}>{authPrompt.pairingCode}</strong>
              </div>
              <div className="muted">{tr('keyLabel', { fp: authPrompt.fingerprint })}</div>
            </div>
            <div className="row" style={{ justifyContent: 'flex-end' }}>
              <button
                className="btn danger"
                onClick={() => {
                  authPrompt.resolve('deny');
                  setAuthPrompt(null);
                }}
              >
                {tr('btnDeny')}
              </button>
              <button
                className="btn"
                onClick={() => {
                  authPrompt.resolve('allow');
                  setAuthPrompt(null);
                }}
              >
                {tr('btnAllowOnce')}
              </button>
              <button
                className="btn success"
                onClick={() => {
                  authPrompt.resolve('allow_trust');
                  setAuthPrompt(null);
                }}
              >
                {tr('btnAllowTrust')}
              </button>
            </div>
          </div>
        </div>
      )}

      {showSettings && (
        <div className="modal-backdrop">
          <div className="modal">
            <h2 style={{ margin: 0 }}>{tr('networkModalTitle')}</h2>
            <div className="muted">{tr('relaysHint')}</div>
            <textarea
              className="input"
              rows={4}
              value={relaysText}
              onChange={(e) => setRelaysText(e.target.value)}
            />
            <div className="muted">{tr('turnHint')}</div>
            <input
              className="input"
              placeholder="turn:turn.cloudflare.com:3478?transport=udp"
              value={turnUrl}
              onChange={(e) => setTurnUrl(e.target.value)}
            />
            <div className="row">
              <input
                className="input"
                placeholder="TURN Username"
                value={turnUser}
                onChange={(e) => setTurnUser(e.target.value)}
              />
              <input
                className="input"
                placeholder="TURN Credential"
                value={turnPass}
                onChange={(e) => setTurnPass(e.target.value)}
              />
            </div>
            <div className="muted">{tr('updateManifestHint')}</div>
            <input
              className="input"
              placeholder="https://api.github.com/repos/waricgo/DirectDesk/releases"
              value={updateUrl}
              onChange={(e) => setUpdateUrl(e.target.value)}
            />
            <div className="row" style={{ justifyContent: 'space-between' }}>
              <button className="btn" onClick={() => void handleManualUpdateCheck()}>
                {tr('updateBtnCheck')}
              </button>
              <div className="row">
                <button className="btn" onClick={() => setShowSettings(false)}>
                  {tr('btnCancel')}
                </button>
                <button className="btn primary" onClick={handleSaveNetworkSettings}>
                  {tr('btnSave')}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {availableUpdate && (
        <div className="modal-backdrop">
          <div className="modal">
            <h2 style={{ margin: 0 }}>
              {tr('updateAvailableTitle', { version: availableUpdate.latestVersion })}
            </h2>
            <div>{tr('updateAvailableBody')}</div>
            {availableUpdate.notes && (
              <div className="list-item" style={{ whiteSpace: 'pre-wrap', fontSize: 13 }}>
                {availableUpdate.notes}
              </div>
            )}
            {updateProgress !== null && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <div className="muted">
                  {updateProgress >= 100
                    ? tr('updateInstalling')
                    : tr('updateDownloading', { pct: updateProgress })}
                </div>
                <div style={{ height: 8, background: '#1e293b', borderRadius: 4, overflow: 'hidden' }}>
                  <div
                    style={{
                      width: `${updateProgress}%`,
                      height: '100%',
                      background: '#3b82f6',
                      transition: 'width 0.15s',
                    }}
                  />
                </div>
              </div>
            )}
            <div className="row" style={{ justifyContent: 'flex-end' }}>
              {updateProgress === null && (
                <button className="btn" onClick={() => setAvailableUpdate(null)}>
                  {tr('updateBtnLater')}
                </button>
              )}
              <button
                className="btn primary"
                disabled={updateProgress !== null}
                onClick={() => void handleInstallUpdate()}
              >
                {tr('updateBtnOk')}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
