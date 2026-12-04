export interface UpdateCandidate {
  available: boolean;
  currentVersion: string;
  latestVersion: string;
  notes: string;
  downloadUrl: string;
  sha256?: string;
  size?: number;
  silentError?: boolean;
}

interface ParsedSemver {
  major: number;
  minor: number;
  patch: number;
  pre: string[];
}

function parseSemver(raw: string): ParsedSemver | null {
  const cleaned = raw.trim().replace(/^v/i, '');
  const [corePart, prePart] = cleaned.split('-', 2);
  const nums = corePart.split('.').map((n) => Number.parseInt(n, 10));
  if (nums.length < 2 || nums.some((n) => Number.isNaN(n) || n < 0)) return null;
  return {
    major: nums[0] ?? 0,
    minor: nums[1] ?? 0,
    patch: nums[2] ?? 0,
    pre: prePart ? prePart.split('.') : [],
  };
}

/**
 * SemVer 2.0.0 comparator.
 * Returns >0 if a > b, <0 if a < b, 0 if equal.
 * Stable release (no prerelease) is higher than prerelease of same core version: 1.0.2 > 1.0.2-alpha.
 */
export function compareSemver(a: string, b: string): number {
  const pa = parseSemver(a);
  const pb = parseSemver(b);
  if (!pa || !pb) return a.localeCompare(b);

  if (pa.major !== pb.major) return pa.major - pb.major;
  if (pa.minor !== pb.minor) return pa.minor - pb.minor;
  if (pa.patch !== pb.patch) return pa.patch - pb.patch;

  if (pa.pre.length === 0 && pb.pre.length === 0) return 0;
  if (pa.pre.length === 0) return 1;
  if (pb.pre.length === 0) return -1;

  const len = Math.max(pa.pre.length, pb.pre.length);
  for (let i = 0; i < len; i++) {
    const ia = pa.pre[i];
    const ib = pb.pre[i];
    if (ia === undefined) return -1;
    if (ib === undefined) return 1;
    const na = /^\d+$/.test(ia) ? Number(ia) : null;
    const nb = /^\d+$/.test(ib) ? Number(ib) : null;
    if (na !== null && nb !== null) {
      if (na !== nb) return na - nb;
    } else if (na !== null) {
      return -1;
    } else if (nb !== null) {
      return 1;
    } else {
      const cmp = ia.localeCompare(ib);
      if (cmp !== 0) return cmp;
    }
  }
  return 0;
}

function extractSha256(digest?: unknown): string | undefined {
  if (typeof digest !== 'string') return undefined;
  const trimmed = digest.trim();
  if (trimmed.toLowerCase().startsWith('sha256:')) {
    return trimmed.slice(7).toLowerCase();
  }
  if (/^[a-f0-9]{64}$/i.test(trimmed)) return trimmed.toLowerCase();
  return undefined;
}

/**
 * Parses either a GitHub Releases API array OR a custom manifest object:
 * { version, notes, windowsUrl, windowsSha256, androidUrl, androidSha256 }
 */
export function parseUpdateInfo(
  json: unknown,
  currentVersion: string,
  platform: 'windows' | 'android',
): UpdateCandidate {
  const noUpdate: UpdateCandidate = {
    available: false,
    currentVersion,
    latestVersion: currentVersion,
    notes: '',
    downloadUrl: '',
  };

  if (Array.isArray(json)) {
    const ext = platform === 'windows' ? '.exe' : '.apk';
    let best: UpdateCandidate | null = null;

    for (const item of json) {
      if (!item || typeof item !== 'object') continue;
      const rel = item as Record<string, unknown>;
      if (rel.draft === true) continue;
      const tag = String(rel.tag_name ?? '').trim();
      if (!tag) continue;
      const assets = Array.isArray(rel.assets) ? rel.assets : [];
      const match = assets.find(
        (a) =>
          a &&
          typeof a === 'object' &&
          typeof (a as Record<string, unknown>).name === 'string' &&
          String((a as Record<string, unknown>).name).toLowerCase().endsWith(ext) &&
          typeof (a as Record<string, unknown>).browser_download_url === 'string',
      ) as Record<string, unknown> | undefined;

      if (!match) continue;
      if (!best || compareSemver(tag, best.latestVersion) > 0) {
        best = {
          available: compareSemver(tag, currentVersion) > 0,
          currentVersion,
          latestVersion: tag.replace(/^v/i, ''),
          notes: String(rel.body ?? '').trim(),
          downloadUrl: String(match.browser_download_url),
          sha256: extractSha256(match.digest),
          size: typeof match.size === 'number' ? match.size : undefined,
        };
      }
    }
    return best ?? noUpdate;
  }

  if (json && typeof json === 'object') {
    const obj = json as Record<string, unknown>;
    const ver = String(obj.version ?? obj.tag_name ?? '').trim();
    const url =
      platform === 'windows'
        ? String(obj.windowsUrl ?? '')
        : String(obj.androidUrl ?? '');
    const sha =
      platform === 'windows'
        ? extractSha256(obj.windowsSha256)
        : extractSha256(obj.androidSha256);

    if (!ver || !url) return noUpdate;
    return {
      available: compareSemver(ver, currentVersion) > 0,
      currentVersion,
      latestVersion: ver.replace(/^v/i, ''),
      notes: String(obj.notes ?? '').trim(),
      downloadUrl: url,
      sha256: sha,
    };
  }

  return noUpdate;
}
