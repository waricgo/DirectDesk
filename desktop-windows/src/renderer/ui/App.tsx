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
import { IncomingAuthPrompt, PeerSessionController } from '../webrtc/peerSession';

export function App() {
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [fingerprint, setFingerprint] = useState('');
  const [hostStatus, setHostStatus] = useState('Инициализация...');
  const [hostConnectedPeer, setHostConnectedPeer] = useState<string | null>(null);
  const [authPrompt, setAuthPrompt] = useState<IncomingAuthPrompt | null>(null);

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
    void (async () => {
      let loaded = await window.directDeskApi.loadConfig();
      if (!loaded.identity) {
        const identity = await generateIdentityKeyPair();
        loaded = await window.directDeskApi.saveConfig({ identity });
      }
      setConfig(loaded);
      setFingerprint(await computeKeyFingerprint(loaded.identity!.pubKeySpkiB64));
      setTurnUrl(loaded.turnConfig?.urls ?? '');
      setTurnUser(loaded.turnConfig?.username ?? '');
      setTurnPass(loaded.turnConfig?.credential ?? '');
      setRelaysText((loaded.relays?.length ? loaded.relays : [...DEFAULT_RELAYS]).join('\n'));
    })();
  }, []);

  useEffect(() => {
    const off = window.directDeskApi.onEmergencyStop(() => {
      hostSessionRef.current?.close('Экстренное завершение (Ctrl+Alt+Shift+Esc)');
      setHostConnectedPeer(null);
      showToast('Удалённый сеанс экстренно остановлен');
    });
    return off;
  }, []);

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
            setHostConnectedPeer(info.deviceName || 'Удалённое устройство');
          },
          onFileProgress: (f) => {
            if (f.savedPath) {
              showToast(`Получен файл: ${f.savedPath}`);
            }
          },
          onClosed: () => {
            setHostConnectedPeer(null);
            setAuthPrompt(null);
            // Re-arm host listener after previous session ends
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

  const handleConnect = async (overrideCode?: string) => {
    if (!config || !config.identity) return;
    const code = normalizeDeviceId(overrideCode ?? targetCode);
    if (!isValidDeviceId(code)) {
      showToast('Введите корректный 9-значный код устройства');
      return;
    }
    if (code === config.deviceId) {
      showToast('Нельзя подключиться к самому себе');
      return;
    }

    clientSessionRef.current?.close();
    setClientState('Поиск устройства...');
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
          showToast('Буфер обмена синхронизирован');
        },
        onFileProgress: (f) => {
          const pct = Math.round(f.progress * 100);
          setFileStatus(
            f.savedPath
              ? `Сохранено: ${f.savedPath}`
              : `${f.direction === 'send' ? 'Отправка' : 'Приём'} ${f.name}: ${pct}%`,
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
      showToast('Постоянный пароль отключён');
      return;
    }
    const record = await createPasswordRecord(newPassword.trim());
    const updated = await window.directDeskApi.saveConfig({ passwordRecord: record });
    setConfig(updated);
    setNewPassword('');
    showToast('Постоянный пароль сохранён (PBKDF2 600k)');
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
    });
    setConfig(updated);
    setShowSettings(false);
    showToast('Сетевые настройки обновлены');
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
      showToast('Буфер обмена отправлен на удалённое устройство');
    }
  };

  if (viewerInfo || clientState) {
    return (
      <div className="viewer-shell" ref={viewerStageRef}>
        <div className="viewer-toolbar">
          <div className="row">
            <span className="pill ok">P2P Зашифровано</span>
            <strong>{viewerInfo?.deviceName || formatDeviceId(targetCode)}</strong>
            {viewerInfo && (
              <span className="muted">
                {stats.fps} FPS • {stats.rttMs} мс • {stats.bitrateKbps} кбит/с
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
              {mutedAudio ? 'Звук выкл' : 'Звук вкл'}
            </button>
            <button className="btn sm" onClick={handleSyncClipboard}>
              Вставить буфер
            </button>
            <button className="btn sm" onClick={handleSendFile}>
              Отправить файл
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
              Полный экран
            </button>
            <button
              className="btn sm danger"
              onClick={() => clientSessionRef.current?.close('Завершено пользователем')}
            >
              Отключиться
            </button>
          </div>
        </div>

        <div className="viewer-stage">
          {!viewerInfo && (
            <div style={{ textAlign: 'center', padding: 32 }}>
              <h3>{clientState}</h3>
              <p className="muted">
                Прямое соединение без серверов (Nostr ECDH + WebRTC DTLS)
              </p>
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
              ◀ Назад
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('HOME')}>
              ⌂ Домой
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('RECENTS')}>
              ▢ Недавние
            </button>
            <button className="btn sm" onClick={() => sendAndroidNav('NOTIFICATIONS')}>
              🔔 Шторка
            </button>
            <span className="muted">| Пульт ТВ:</span>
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
                placeholder="Ввод текста на Android/TV..."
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
                Отправить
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
          <div className="brand-badge">D</div>
          <span>DirectDesk P2P</span>
          <span className="pill ok">Без серверов • E2EE</span>
        </div>
        <div className="row">
          {toast && <span className="pill warn">{toast}</span>}
          <button className="btn sm" onClick={() => setShowSettings(true)}>
            ⚙ Сеть и TURN
          </button>
        </div>
      </header>

      {hostConnectedPeer && (
        <div className="host-active-banner">
          <div>
            <strong>Идёт удалённый сеанс: {hostConnectedPeer}</strong>{' '}
            <span className="muted">(экстренная остановка: Ctrl+Alt+Shift+Esc)</span>
          </div>
          <button
            className="btn danger sm"
            onClick={() => hostSessionRef.current?.close('Завершено владельцем ПК')}
          >
            Завершить сеанс
          </button>
        </div>
      )}

      <main className="main-grid">
        <section className="card">
          <div className="row" style={{ justifyContent: 'space-between' }}>
            <h2>Это устройство (Windows)</h2>
            <span className="pill">{hostStatus}</span>
          </div>

          <div className="device-code-box">
            <div>
              <div className="muted">Ваш 9-значный код для входа</div>
              <div className="device-code">
                {config ? formatDeviceId(config.deviceId) : '...'}
              </div>
              <div className="muted">Отпечаток ключа: {fingerprint || '...'}</div>
            </div>
            <button
              className="btn"
              onClick={async () => {
                if (!config) return;
                await window.directDeskApi.writeClipboard(config.deviceId);
                showToast('Код скопирован');
              }}
            >
              Копировать
            </button>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div className="muted">
              Постоянный пароль (PBKDF2-SHA256):{' '}
              <strong>{config?.passwordRecord ? 'Установлен' : 'Не задан (вход по кнопке)'}</strong>
            </div>
            <div className="row">
              <input
                type="password"
                className="input"
                placeholder="Новый постоянный пароль (пусто — отключить)"
                value={newPassword}
                onChange={(e) => setNewPassword(e.target.value)}
              />
              <button className="btn" onClick={handleSavePassword}>
                Сохранить
              </button>
            </div>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div className="muted">
              Доверенные устройства ({config?.trustedPeers.length ?? 0})
            </div>
            {config?.trustedPeers.map((peer) => (
              <div key={peer.pubKeySpkiB64} className="list-item">
                <div>
                  <div>
                    <strong>{peer.deviceName}</strong> ({formatDeviceId(peer.deviceId)})
                  </div>
                  <div className="muted">Ключ: {peer.fingerprint}</div>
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
                  Удалить
                </button>
              </div>
            ))}
          </div>
        </section>

        <section className="card">
          <h2>Подключиться к устройству (ПК / Android / Android TV)</h2>
          <input
            className="input code-input"
            placeholder="000 000 000"
            value={targetCode}
            onChange={(e) => setTargetCode(e.target.value)}
          />
          <div className="row">
            <input
              type="password"
              className="input"
              placeholder="Постоянный пароль (если настроен)"
              value={targetPassword}
              onChange={(e) => setTargetPassword(e.target.value)}
            />
            <input
              className="input"
              placeholder="Имя контакта (напр. ТВ в гостиной)"
              value={contactLabel}
              onChange={(e) => setContactLabel(e.target.value)}
            />
          </div>
          <button className="btn primary" onClick={() => void handleConnect()}>
            Подключиться по P2P
          </button>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 8, marginTop: 6 }}>
            <div className="muted">Недавние устройства</div>
            {(!config || config.contacts.length === 0) && (
              <div className="muted">Список пока пуст — сохранённые устройства появятся здесь</div>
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
                  Войти
                </button>
              </div>
            ))}
          </div>
        </section>
      </main>

      {authPrompt && (
        <div className="modal-backdrop">
          <div className="modal">
            <h2 style={{ margin: 0 }}>Входящий запрос подключения</h2>
            <div>
              Устройство <strong>{authPrompt.deviceName}</strong> (ID:{' '}
              {formatDeviceId(authPrompt.deviceId)}) хочет подключиться к вашему экрану.
            </div>
            <div className="list-item">
              <div>
                <div className="muted">Код проверки безопасности</div>
                <strong style={{ fontSize: 22, letterSpacing: 3 }}>{authPrompt.pairingCode}</strong>
              </div>
              <div className="muted">Отпечаток: {authPrompt.fingerprint}</div>
            </div>
            <div className="row" style={{ justifyContent: 'flex-end' }}>
              <button
                className="btn danger"
                onClick={() => {
                  authPrompt.resolve('deny');
                  setAuthPrompt(null);
                }}
              >
                Отклонить
              </button>
              <button
                className="btn"
                onClick={() => {
                  authPrompt.resolve('allow');
                  setAuthPrompt(null);
                }}
              >
                Разрешить 1 раз
              </button>
              <button
                className="btn success"
                onClick={() => {
                  authPrompt.resolve('allow_trust');
                  setAuthPrompt(null);
                }}
              >
                Разрешить и запомнить
              </button>
            </div>
          </div>
        </div>
      )}

      {showSettings && (
        <div className="modal-backdrop">
          <div className="modal">
            <h2 style={{ margin: 0 }}>Сетевые настройки (Nostr + TURN)</h2>
            <div className="muted">
              Публичные релеи (используются только 1–2 сек для поиска по коду):
            </div>
            <textarea
              className="input"
              rows={4}
              value={relaysText}
              onChange={(e) => setRelaysText(e.target.value)}
            />
            <div className="muted">
              Опциональный TURN-сервер для жёсткого мобильного 4G/5G NAT:
            </div>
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
            <div className="row" style={{ justifyContent: 'flex-end' }}>
              <button className="btn" onClick={() => setShowSettings(false)}>
                Отмена
              </button>
              <button className="btn primary" onClick={handleSaveNetworkSettings}>
                Сохранить
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
