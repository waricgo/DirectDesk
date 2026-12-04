import { describe, expect, it } from 'vitest';
import { compareSemver, parseUpdateInfo } from '../shared/semver';

describe('SemVer & Auto-Updater Manifest Parser', () => {
  it('compares stable and pre-release versions accurately', () => {
    expect(compareSemver('v1.0.2-alpha', '1.0.1-alpha')).toBeGreaterThan(0);
    expect(compareSemver('1.0.2', '1.0.2-alpha')).toBeGreaterThan(0);
    expect(compareSemver('1.1.0-alpha', '1.0.9')).toBeGreaterThan(0);
    expect(compareSemver('v1.0.2-alpha', '1.0.2-alpha')).toBe(0);
    expect(compareSemver('1.0.0', '1.0.1-alpha')).toBeLessThan(0);
  });

  it('parses GitHub Releases API array with SHA-256 digest', () => {
    const ghPayload = [
      {
        tag_name: 'v1.0.1-alpha',
        draft: false,
        body: 'Old release',
        assets: [
          {
            name: 'DirectDesk-Windows-Portable.exe',
            browser_download_url: 'https://example.com/old.exe',
            size: 1000,
          },
        ],
      },
      {
        tag_name: 'v1.0.3-alpha',
        draft: false,
        body: 'New features',
        assets: [
          {
            name: 'DirectDesk-Windows-Portable.exe',
            browser_download_url: 'https://example.com/new.exe',
            size: 78000000,
            digest: 'sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
          },
          {
            name: 'DirectDesk-Android-Universal.apk',
            browser_download_url: 'https://example.com/new.apk',
            size: 34000000,
            digest: 'sha256:fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210',
          },
        ],
      },
    ];

    const win = parseUpdateInfo(ghPayload, '1.0.2-alpha', 'windows');
    expect(win.available).toBe(true);
    expect(win.latestVersion).toBe('1.0.3-alpha');
    expect(win.downloadUrl).toBe('https://example.com/new.exe');
    expect(win.sha256).toBe('0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef');

    const upToDate = parseUpdateInfo(ghPayload, '1.0.3-alpha', 'windows');
    expect(upToDate.available).toBe(false);
  });

  it('parses custom JSON manifest format', () => {
    const manifest = {
      version: '1.1.0',
      notes: 'Custom self-hosted update',
      windowsUrl: 'https://cdn.example.com/DirectDesk.exe',
      windowsSha256: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
      androidUrl: 'https://cdn.example.com/DirectDesk.apk',
      androidSha256: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
    };
    const res = parseUpdateInfo(manifest, '1.0.2-alpha', 'windows');
    expect(res.available).toBe(true);
    expect(res.latestVersion).toBe('1.1.0');
    expect(res.downloadUrl).toBe('https://cdn.example.com/DirectDesk.exe');
    expect(res.sha256).toBe('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');
  });
});
