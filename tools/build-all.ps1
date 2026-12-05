$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent $PSScriptRoot
$DistDir = Join-Path $RootDir "dist"
$ToolchainDir = Join-Path $env:LOCALAPPDATA "DirectDeskBuild\toolchain"

New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
New-Item -ItemType Directory -Force -Path $ToolchainDir | Out-Null

Write-Host "=== [1/4] Testing & Building Pure Rust Windows Application (.exe) ===" -ForegroundColor Cyan
$RustBuildDir = Join-Path $env:LOCALAPPDATA "DirectDeskBuild\src\desktop-rust"
if (-not (Test-Path $RustBuildDir)) {
  $RustBuildDir = Join-Path $RootDir "desktop-rust"
}

$env:RUSTUP_HOME = Join-Path $ToolchainDir "rustup"
$env:CARGO_HOME = Join-Path $ToolchainDir "cargo"
$env:OPUS_LIB_DIR = Join-Path $ToolchainDir "opus\lib"
$env:PATH = "$(Join-Path $ToolchainDir 'cargo\bin');$(Join-Path $ToolchainDir 'w64devkit\bin');$env:PATH"

Push-Location $RustBuildDir
try {
  cargo test
  if ($LASTEXITCODE -ne 0) { throw "Windows Rust unit tests failed" }
  cargo build --release --target x86_64-pc-windows-gnu
  if ($LASTEXITCODE -ne 0) { throw "Windows Rust release build failed" }
  Copy-Item -Force "target\x86_64-pc-windows-gnu\release\directdesk.exe" (Join-Path $DistDir "DirectDesk-Windows-Portable.exe")
} finally {
  Pop-Location
}

Write-Host "=== [2/4] Ensuring Portable JDK 17, Gradle 8.7 & Android SDK 34 ===" -ForegroundColor Cyan
$JdkDir = Join-Path $ToolchainDir "jdk-17"
$GradleDir = Join-Path $ToolchainDir "gradle-8.7"
$SdkDir = Join-Path $ToolchainDir "android-sdk"

if (-not (Test-Path "$JdkDir\bin\java.exe")) {
  throw "JDK 17 not found at $JdkDir. Run setup or install JDK 17."
}
if (-not (Test-Path "$GradleDir\bin\gradle.bat")) {
  throw "Gradle 8.7 not found at $GradleDir."
}
if (-not (Test-Path "$SdkDir\platforms\android-34")) {
  throw "Android SDK 34 not found at $SdkDir."
}

$env:JAVA_HOME = $JdkDir
$env:ANDROID_HOME = $SdkDir
$env:ANDROID_SDK_ROOT = $SdkDir
$env:GRADLE_USER_HOME = Join-Path $ToolchainDir "gradle-home"
$env:PATH = "$JdkDir\bin;$GradleDir\bin;$SdkDir\platform-tools;$env:PATH"

Write-Host "=== [3/4] Testing & Building Android / Android TV Application (.apk) ===" -ForegroundColor Cyan
$AndroidDir = Join-Path $RootDir "android-app"
New-Item -ItemType Directory -Force -Path "$AndroidDir\app\src\main\assets" | Out-Null
Copy-Item -Force (Join-Path $RootDir "protocol\locales.json") "$AndroidDir\app\src\main\assets\locales.json"
Push-Location $AndroidDir
try {
  & "$GradleDir\bin\gradle.bat" --no-daemon testDebugUnitTest assembleRelease
  if ($LASTEXITCODE -ne 0) { throw "Android Gradle build failed" }
  Copy-Item -Force "app\build\outputs\apk\release\app-release.apk" (Join-Path $DistDir "DirectDesk-Android-Universal.apk")
} finally {
  Pop-Location
}

Write-Host "=== [4/4] Done! Output files in $DistDir ===" -ForegroundColor Green
Get-ChildItem $DistDir | Select-Object Name, Length
