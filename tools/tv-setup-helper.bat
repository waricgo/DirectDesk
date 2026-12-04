@echo off
chcp 65001 >nul
echo ===============================================================
echo   DirectDesk — Помощник первичной настройки Android TV / телефона
echo ===============================================================
echo.
echo Этот скрипт один раз выдаёт разрешение PROJECT_MEDIA через ADB,
echo чтобы Android TV не спрашивал "Начать запись экрана?" при каждом входе.
echo.
echo Предварительно включите "Отладку по USB / Отладку по сети" на ТВ.
echo.
set /p TV_ADDR="Введите IP-адрес Android TV (или нажмите Enter, если подключено по USB): "

where adb >nul 2>nul
if errorlevel 1 (
  set "PATH=%LOCALAPPDATA%\DirectDeskBuild\toolchain\android-sdk\platform-tools;%PATH%"
)

if not "%TV_ADDR%"=="" (
  adb connect %TV_ADDR%:5555
)

echo.
echo Устанавливаем разрешение захвата экрана и отключаем сон для DirectDesk...
adb shell appops set com.directdesk.p2p PROJECT_MEDIA allow
adb shell dumpsys deviceidle whitelist +com.directdesk.p2p
echo.
echo Готово! Теперь на Android TV можно входить по постоянному паролю без пульта.
pause
