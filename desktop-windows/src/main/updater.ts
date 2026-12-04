import { app, shell } from 'electron';
import { spawn } from 'child_process';
import crypto from 'crypto';
import fs from 'fs';
import path from 'path';
import { parseUpdateInfo, UpdateCandidate } from '../shared/semver';

export const DEFAULT_UPDATE_URL =
  'https://api.github.com/repos/waricgo/DirectDesk/releases';

export async function checkForUpdates(customUrl?: string | null): Promise<UpdateCandidate> {
  const currentVersion = app.getVersion();
  const targetUrl = customUrl?.trim() || DEFAULT_UPDATE_URL;

  try {
    const res = await fetch(targetUrl, {
      headers: {
        'User-Agent': `DirectDesk/${currentVersion}`,
        Accept: 'application/vnd.github+json',
      },
    });
    if (res.status === 404 && !customUrl?.trim()) {
      // Private GitHub repository returns 404 to unauthenticated requests; fail silently
      return {
        available: false,
        currentVersion,
        latestVersion: currentVersion,
        notes: '',
        downloadUrl: '',
        silentError: true,
      };
    }
    if (!res.ok) {
      throw new Error(`HTTP ${res.status}`);
    }
    const json = (await res.json()) as unknown;
    return parseUpdateInfo(json, currentVersion, 'windows');
  } catch (err) {
    if (!customUrl?.trim()) {
      return {
        available: false,
        currentVersion,
        latestVersion: currentVersion,
        notes: '',
        downloadUrl: '',
        silentError: true,
      };
    }
    throw err;
  }
}

export async function downloadAndInstallUpdate(
  info: UpdateCandidate,
  onProgress: (pct: number) => void,
): Promise<void> {
  if (!info.downloadUrl) {
    throw new Error('Missing download URL');
  }

  const safeVer = info.latestVersion.replace(/[^a-zA-Z0-9._-]/g, '_');
  const destPath = path.join(app.getPath('temp'), `DirectDesk-update-${safeVer}.exe`);

  const res = await fetch(info.downloadUrl, {
    headers: { 'User-Agent': `DirectDesk/${app.getVersion()}` },
    redirect: 'follow',
  });
  if (!res.ok || !res.body) {
    throw new Error(`Download failed: HTTP ${res.status}`);
  }

  const totalBytes = Number(res.headers.get('content-length') ?? info.size ?? 0);
  const hash = crypto.createHash('sha256');
  const out = fs.createWriteStream(destPath);
  const reader = res.body.getReader();

  let received = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) {
        const buf = Buffer.from(value);
        hash.update(buf);
        out.write(buf);
        received += buf.length;
        if (totalBytes > 0) {
          onProgress(Math.min(99, Math.round((received / totalBytes) * 100)));
        }
      }
    }
    await new Promise<void>((resolve, reject) => {
      out.end(() => resolve());
      out.on('error', reject);
    });
  } catch (err) {
    out.close();
    if (fs.existsSync(destPath)) fs.unlinkSync(destPath);
    throw err;
  }

  onProgress(100);

  if (info.sha256) {
    const actual = hash.digest('hex').toLowerCase();
    if (actual !== info.sha256.toLowerCase()) {
      if (fs.existsSync(destPath)) fs.unlinkSync(destPath);
      throw new Error('SHA-256 verification failed');
    }
  }

  const portableExe = process.env.PORTABLE_EXECUTABLE_FILE;
  if (portableExe && process.platform === 'win32') {
    const scriptPath = path.join(app.getPath('temp'), `directdesk-apply-${Date.now()}.cmd`);
    const escapedSrc = destPath.replace(/"/g, '""');
    const escapedDst = portableExe.replace(/"/g, '""');
    const script = [
      '@echo off',
      'setlocal',
      'set /a tries=0',
      ':retry',
      'timeout /t 1 /nobreak >nul',
      `move /Y "${escapedSrc}" "${escapedDst}" >nul 2>nul`,
      'if errorlevel 1 (',
      '  set /a tries+=1',
      '  if %tries% LSS 20 goto retry',
      `  start "" "${escapedSrc}"`,
      '  goto cleanup',
      ')',
      `start "" "${escapedDst}"`,
      ':cleanup',
      'del "%~f0" >nul 2>nul',
    ].join('\r\n');
    fs.writeFileSync(scriptPath, script, 'utf8');
    const child = spawn('cmd.exe', ['/c', scriptPath], {
      detached: true,
      windowsHide: true,
      stdio: 'ignore',
    });
    child.unref();
    app.quit();
  } else {
    await shell.openPath(destPath);
    app.quit();
  }
}
