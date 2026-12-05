# DirectDesk — Бессерверный P2P удалённый доступ (Windows + macOS + Linux + Android / TV)

Полностью автономное кроссплатформенное приложение удалённого рабочего стола и удалённой поддержки устройств на **чистом Rust** и **Kotlin/Android** без собственных серверов:

- **0 собственных серверов**: поиск устройств по 9-значному коду через распределённый пул публичных Nostr-релеев (`kind: 25950`, сообщения только в памяти без сохранения на диск, сквозное шифрование `ECDH P-256 + HKDF + AES-256-GCM`).
- **Нативный P2P-канал WebRTC (DTLS-SRTP) на всех платформах**:
  - **Windows** (`DirectDesk-Windows-Portable.exe`): DXGI Desktop Duplication + аппаратный H.264 через Media Foundation + системный звук WASAPI Loopback / Opus 48 кГц стерео + `SendInput` + глобальный стоп `Ctrl+Alt+Shift+Esc`.
  - **macOS Universal** (`DirectDesk-macOS-Universal.dmg` — Apple Silicon `arm64` + Intel `x86_64`): CoreGraphics 10-bit/Retina-safe захват + встроенный OpenH264 + `CGEvent` ввод + системный звук при наличии BlackHole/Loopback + быстрый переключатель `⌘ ↔ Ctrl` и проверка прав macOS.
  - **Linux x86_64** (`DirectDesk-Linux-x86_64.AppImage`): полноценная поддержка **X11** (`x11rb` RandR + XTest) и **Wayland** (XDG `RemoteDesktop` + `ScreenCast` Portal с запоминанием `restore_token` + PipeWire) + OpenH264 + системный звук `parec` / Opus.
  - **Android / Android TV** (`DirectDesk-Android-Universal.apk`): MediaProjection H.264 + `AccessibilityService` ввод / пульт Android TV.
- **Продуманный просмотр**: режимы `Вписать`, `По высоте`, `1:1`, `Умный экран`, полосы прокрутки, `✋ Рука` / средняя кнопка / `Space + ЛКМ`, кнопки быстрого перехода `1/3 · 2/3 · 3/3` (NVIDIA Surround / Ultrawide), span на несколько мониторов, смена разрешения на лету (`Auto`, `720p`, `1080p`, `1440p`, `Оригинал`), общий буфер обмена, передача файлов (SHA-256), 20 языков и встроенное автообновление по ОС.
- **Защита доступа**:
  - постоянный ключ устройства `ECDSA P-256` и белый список «Доверенных устройств»;
  - постоянный пароль на базе `PBKDF2-HMAC-SHA256` (600 000 итераций) + `HMAC Challenge-Response` внутри зашифрованного канала;
  - автоматическая блокировка перебора после 5 неверных попыток на 5 минут.

## Релизные сборки (`GitHub Releases` / `dist/`)

- `DirectDesk-Windows-Portable.exe` — автономный бинарник для Windows x64 (без установки и внешних DLL).
- `DirectDesk-macOS-Universal.dmg` — единый `.dmg` для macOS (Apple Silicon `arm64` + Intel `x86_64`, macOS 11+).
- `DirectDesk-Linux-x86_64.AppImage` — портативный AppImage для дистрибутивов Linux x86_64 (X11 и Wayland).
- `DirectDesk-Android-Universal.apk` — единый APK для Android и Android TV (`armeabi-v7a`, `arm64-v8a`, `x86_64`).

## Быстрая настройка

1. **Windows / Linux / macOS**: запустите DirectDesk — сразу покажется 9-значный код. На macOS при первом запуске выдайте разрешения **Запись экрана** и **Accessibility** по кнопкам на главном экране. На Wayland при первом подключении выберите экран в системном окне портала — дальнейшие сессии восстановятся через сохранённый токен.
2. **Android / Android TV**: установите `DirectDesk-Android-Universal.apk`, включите **Спецвозможности** для DirectDesk, задайте постоянный пароль и нажмите **«Включить приём подключений»** *(опционально `tools\tv-setup-helper.bat` для автоприёма на Android TV)*.
3. **Подключение**: введите 9-значный код удалённого устройства и пароль (или подтвердите запрос на удалённом экране). Между Windows/Linux и macOS в тулбаре доступна кнопка `⌘ ↔ Ctrl` для автоматической подмены горячих клавиш.

## Экстренное отключение

- **На Windows / macOS / Linux**: кнопка **«Завершить сеанс»** на зелёном баннере или комбинация `Ctrl + Alt + Shift + Esc`.
- **На Android / Android TV**: кнопка **«Завершить»** в шторке уведомлений или **«Остановить приём»** в приложении.
