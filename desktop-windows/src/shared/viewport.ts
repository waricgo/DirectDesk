export type ViewportMode = 'fit' | 'fit-height' | 'actual' | 'smart';
export type SmartFollowStyle = 'edge-pan' | 'proportional';

export interface ViewportGeometry {
  zoom: number;
  width: number;
  height: number;
  maxScrollX: number;
  maxScrollY: number;
  scrollable: boolean;
}

export const MIN_ZOOM = 0.25;
export const MAX_ZOOM = 3.0;
export const DEFAULT_EDGE_DEADZONE = 0.7;

export function clamp(value: number, min: number, max: number): number {
  if (min > max) return min;
  return Math.max(min, Math.min(max, value));
}

export function computeViewportGeometry(params: {
  mode: ViewportMode;
  videoWidth: number;
  videoHeight: number;
  stageWidth: number;
  stageHeight: number;
  zoomOverride?: number | null;
}): ViewportGeometry {
  const { mode, videoWidth, videoHeight, stageWidth, stageHeight, zoomOverride } = params;
  if (videoWidth <= 0 || videoHeight <= 0 || stageWidth <= 0 || stageHeight <= 0) {
    return {
      zoom: 1,
      width: 0,
      height: 0,
      maxScrollX: 0,
      maxScrollY: 0,
      scrollable: false,
    };
  }

  let baseZoom: number;
  switch (mode) {
    case 'fit':
      baseZoom = Math.min(stageWidth / videoWidth, stageHeight / videoHeight);
      break;
    case 'fit-height':
      baseZoom = stageHeight / videoHeight;
      break;
    case 'actual':
      baseZoom = 1.0;
      break;
    case 'smart':
      baseZoom =
        videoWidth / videoHeight >= 2.0
          ? stageHeight / videoHeight
          : Math.max(1.0, stageHeight / videoHeight);
      break;
  }

  const rawZoom = zoomOverride != null && mode !== 'fit' ? zoomOverride : baseZoom;
  const zoom = clamp(rawZoom, MIN_ZOOM, MAX_ZOOM);

  const width = Math.max(1, Math.round(videoWidth * zoom));
  const height = Math.max(1, Math.round(videoHeight * zoom));
  const maxScrollX = Math.max(0, width - stageWidth);
  const maxScrollY = Math.max(0, height - stageHeight);
  const scrollable = maxScrollX > 2 || maxScrollY > 2;

  return {
    zoom,
    width,
    height,
    maxScrollX,
    maxScrollY,
    scrollable,
  };
}

/**
 * Returns normalized velocity in [-1, 1] for edge-panning.
 * Inside the central deadzone (default 70%, i.e. [0.15, 0.85]), returns 0 so
 * clicking and typing feel completely steady. Near the outer edges, ramps up
 * quadratically to -1 (left/top) or +1 (right/bottom).
 */
export function computeEdgePanVelocity(
  cursorRatio: number,
  deadzone = DEFAULT_EDGE_DEADZONE,
): number {
  const ratio = clamp(cursorRatio, 0, 1);
  const edge = (1 - clamp(deadzone, 0, 1)) / 2;
  if (edge <= 0) return 0;

  const EPS = 1e-9;
  if (ratio < edge - EPS) {
    const depth = (edge - ratio) / edge;
    return -(depth * depth);
  }
  if (ratio > 1 - edge + EPS) {
    const depth = (ratio - (1 - edge)) / edge;
    return depth * depth;
  }
  return 0;
}

/**
 * Maps cursor ratio in [margin, 1 - margin] linearly to [0, maxScroll].
 */
export function computeProportionalScroll(
  cursorRatio: number,
  maxScroll: number,
  margin = 0.05,
): number {
  if (maxScroll <= 0) return 0;
  const safeMargin = clamp(margin, 0, 0.45);
  const span = 1 - 2 * safeMargin;
  if (span <= 0) return maxScroll / 2;
  const EPS = 1e-9;
  if (cursorRatio <= safeMargin + EPS) return 0;
  if (cursorRatio >= 1 - safeMargin - EPS) return maxScroll;
  const normalized = clamp((cursorRatio - safeMargin) / span, 0, 1);
  return normalized * maxScroll;
}

/**
 * Detects multi-monitor Surround / super-ultrawide aspect ratios.
 * - >= 4.0 (e.g. 5760x1080 = 5.33, 3x 4:3 = 4.0) -> 3 segments (1/3, 2/3, 3/3)
 * - >= 2.4 (e.g. 3840x1080 = 3.55, 32:9 = 3.55) -> 2 segments (1/2, 2/2)
 * - otherwise -> 0 (standard single display)
 */
export function detectUltrawideSegments(videoWidth: number, videoHeight: number): number {
  if (videoWidth <= 0 || videoHeight <= 0) return 0;
  const aspect = videoWidth / videoHeight;
  if (aspect >= 4.0) return 3;
  if (aspect >= 2.4) return 2;
  return 0;
}

/**
 * Computes scrollLeft to center segment `segmentIndex` (0-based) in the stage.
 */
export function computeSegmentScrollLeft(
  segmentIndex: number,
  segmentCount: number,
  renderedWidth: number,
  stageWidth: number,
): number {
  const maxScrollX = Math.max(0, renderedWidth - stageWidth);
  if (segmentCount <= 1 || maxScrollX <= 0) return 0;
  const idx = clamp(segmentIndex, 0, segmentCount - 1);
  const segCenter = ((idx + 0.5) / segmentCount) * renderedWidth;
  return Math.round(clamp(segCenter - stageWidth / 2, 0, maxScrollX));
}
