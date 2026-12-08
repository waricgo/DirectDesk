# DirectDesk

**Бессерверный P2P удалённый рабочий стол и поддержка Android / Android TV — на чистом Rust и Kotlin**

[![Release](https://img.shields.io/github/v/release/waricgo/DirectDesk?include_prereleases&style=flat-square)](https://github.com/waricgo/DirectDesk/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg?style=flat-square)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20Android%20%2F%20TV-brightgreen?style=flat-square)](#скачать)

> **[English version (README.md)](README.md)**

DirectDesk — автономное кроссплатформенное приложение для удалённого доступа и помощи устройствам на **Windows**, **macOS**, **Linux (X11 и Wayland)** и **Android / Android TV** по **9-значному коду** — без собственных серверов, аккаунтов и подписок.

---

## Основные возможности

- **0 собственных серверов**: поиск устройств по 9-значному коду через распределённый пул публичных Nostr-релеев (`NIP-01 kind: 25950`, сообщения только в памяти без сохранения на диск, сквозное шифрование `ECDH P-256 + HKDF-SHA256 + AES-256-GCM`). Релеи и TURN можно переопределить в настройках.
- **Прямой P2P-канал WebRTC (DTLS-SRTP)**: видео H.264 до 60 FPS с минимальной задержкой, системный звук Opus 48 кГц стерео, ввод мыши/клавиатуры/тачей, общий буфер обмена и передача файлов с проверкой SHA-256.
- **Чистый Rust на десктопе**: один компактный переносимый файл (~8–13 МБ) без Electron и внешних рантаймов.
- **Удобный просмотр**: режимы `Подогнать`, `По высоте`, `1:1` + зум `25%–300%`, `Умный экран`, `✋ Рука` / средняя кнопка / `Space + ЛКМ`, быстрые переходы `1/3 · 2/3 · 3/3` (Ultrawide / NVIDIA Surround), растягивание на несколько мониторов и смена качества на лету (`Авто`, `720p`, `1080p`, `1440p`, `Оригинал`).
- **20 языков и автообновление**: переключение языка на лету (включая RTL) и встроенное обновление с проверкой `SHA256SUMS.txt`.
- **Безопасность**: ключ устройства `ECDSA P-256`, белый список доверенных устройств, постоянный пароль `PBKDF2-HMAC-SHA256` (600 000 итераций) + `HMAC Challenge-Response`, блокировка перебора (5 попыток / 5 минут) и экстренный стоп `Ctrl + Alt + Shift + Esc`.

---

## Скачать

Актуальные сборки и контрольные суммы (`SHA256SUMS.txt`) доступны в **[GitHub Releases](https://github.com/waricgo/DirectDesk/releases)**:

| Платформа | Файл | Возможности |
| --- | --- | --- |
| **Windows (x64)** | `DirectDesk-Windows-Portable.exe` | Один автономный `.exe` (DXGI Desktop Duplication, аппаратный H.264 Media Foundation, системный звук WASAPI Loopback, 0 внешних DLL) |
| **macOS (Universal)** | `DirectDesk-macOS-Universal.dmg` | Apple Silicon (`arm64`) + Intel (`x86_64`), macOS 11+ (CoreGraphics, OpenH264, `CGEvent`, кнопка `⌘ ↔ Ctrl`) |
| **Linux (Ubuntu / Debian)** | `DirectDesk-Linux-amd64.deb` | Нативный `.deb` пакет (Ubuntu 22.04 / 24.04+ AMD64, ярлык в меню, иконка + автоустановка зависимостей Wayland/PipeWire и звука) |
| **Linux (`.sh` установщик)** | `DirectDesk-Linux-Install.sh` | Универсальный `.sh` скрипт установки с проверкой SHA-256 (ставит `.deb` на Ubuntu/Debian или AppImage на других дистрибутивах) |
| **Linux (Portable)** | `DirectDesk-Linux-x86_64.AppImage` | Портативный AppImage для **X11** (`x11rb` RandR/XTest) и **Wayland** (`ashpd` XDG Portal + PipeWire) |
| **Android / Android TV** | `DirectDesk-Android-Universal.apk` | Единый APK (`arm64-v8a`, `armeabi-v7a`, `x86_64`), MediaProjection H.264, Accessibility тапы/пульт TV, интерфейс Leanback |

---

## Быстрый старт

### Windows
1. Скачайте и запустите `DirectDesk-Windows-Portable.exe`.
2. Сообщите свой **9-значный код** для подключения или введите код удалённого устройства.

### Linux (Ubuntu / Debian `.deb`, `.sh` скрипт или `AppImage`)

- **Вариант 1 — нативный `.deb` для Ubuntu / Debian (рекомендуется)**:
  ```bash
  sudo apt install ./DirectDesk-Linux-amd64.deb
  ```
  После установки запускайте **DirectDesk** из меню приложений или командой `directdesk`.
- **Вариант 2 — установка одной командой через `.sh` (с проверкой SHA-256)**:
  ```bash
  curl -fsSL https://raw.githubusercontent.com/waricgo/DirectDesk/main/tools/install-linux.sh | bash
  ```
  *(Или скачайте `DirectDesk-Linux-Install.sh` со страницы релизов и выполните `bash DirectDesk-Linux-Install.sh`.)*
- **Вариант 3 — портативный `AppImage`**:
  ```bash
  chmod +x DirectDesk-Linux-x86_64.AppImage
  ./DirectDesk-Linux-x86_64.AppImage
  # Если нет libfuse2 (Ubuntu 22.04 / 24.04 / Arch):
  ./DirectDesk-Linux-x86_64.AppImage --appimage-extract-and-run
  ```
- **Wayland**: при первом входящем подключении подтвердите доступ к экрану/вводу в системном окне XDG Portal — DirectDesk сохранит `restore_token` для следующих сеансов. Пакет `.deb` автоматически подтягивает зависимости `pipewire`, `gstreamer1.0-pipewire` и `pulseaudio-utils`.
- **Звук**: захват системного звука использует `parec @DEFAULT_MONITOR@` (PulseAudio / PipeWire-Pulse).

### macOS
1. Откройте `DirectDesk-macOS-Universal.dmg` и перетащите **DirectDesk** в «Программы».
2. При первом запуске выдайте права **Запись экрана** и **Универсальный доступ (Accessibility)** кнопками с главного экрана.
3. При подключении между macOS и Windows/Linux используйте кнопку **`⌘ ↔ Ctrl`** в верхней панели.

### Android / Android TV
1. Установите `DirectDesk-Android-Universal.apk`.
2. Включите **Спецвозможности** для DirectDesk, при желании задайте постоянный пароль и нажмите **«Включить приём подключений»**.
3. Для приставок Android TV доступен помощник `tools/tv-setup-helper.bat`.

---

## Экстренное отключение

- **Windows / macOS / Linux**: кнопка **«Завершить сеанс»** на зелёном баннере или глобальная комбинация **`Ctrl + Alt + Shift + Esc`**.
- **Android / Android TV**: кнопка **«Завершить»** в уведомлении или **«Остановить приём»** в приложении.

---

## Безопасность, приватность и лицензия

- **Только для авторизованного доступа**: DirectDesk предназначен исключительно для законного удалённого доступа к своим устройствам и помощи с явного согласия владельца. Подробности шифрования, приватности (0 телеметрии и 0 центральных серверов) и порядок сообщения об уязвимостях описаны в [SECURITY.md](SECURITY.md).
- **Лицензия**: **[MIT License](LICENSE)**.
- **Сторонние компоненты**: лицензии и уведомления (`webrtc-util`, `libopus`, `OpenH264`, `libwebrtc` и др.) указаны в [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
- **Участие в разработке**: см. [CONTRIBUTING.md](CONTRIBUTING.md).
