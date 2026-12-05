import { describe, expect, it } from 'vitest';
import {
  computeEdgePanVelocity,
  computeProportionalScroll,
  computeSegmentScrollLeft,
  computeViewportGeometry,
  detectUltrawideSegments,
} from './viewport';

describe('viewport geometry', () => {
  it('computes fit, fit-height, actual, and smart modes for 5760x1080 NVIDIA Surround on 1920x1000 stage', () => {
    const fit = computeViewportGeometry({
      mode: 'fit',
      videoWidth: 5760,
      videoHeight: 1080,
      stageWidth: 1920,
      stageHeight: 1000,
    });
    expect(fit.width).toBe(1920);
    expect(fit.height).toBe(360);
    expect(fit.scrollable).toBe(false);

    const fitHeight = computeViewportGeometry({
      mode: 'fit-height',
      videoWidth: 5760,
      videoHeight: 1080,
      stageWidth: 1920,
      stageHeight: 1000,
    });
    expect(fitHeight.height).toBe(1000);
    expect(fitHeight.width).toBe(5333);
    expect(fitHeight.maxScrollX).toBe(3413);
    expect(fitHeight.maxScrollY).toBe(0);
    expect(fitHeight.scrollable).toBe(true);

    const actual = computeViewportGeometry({
      mode: 'actual',
      videoWidth: 5760,
      videoHeight: 1080,
      stageWidth: 1920,
      stageHeight: 1000,
    });
    expect(actual.zoom).toBe(1);
    expect(actual.width).toBe(5760);
    expect(actual.height).toBe(1080);
    expect(actual.maxScrollX).toBe(3840);
    expect(actual.maxScrollY).toBe(80);
    expect(actual.scrollable).toBe(true);

    const smart = computeViewportGeometry({
      mode: 'smart',
      videoWidth: 5760,
      videoHeight: 1080,
      stageWidth: 1920,
      stageHeight: 1000,
    });
    expect(smart.height).toBe(1000);
    expect(smart.width).toBe(5333);
    expect(smart.scrollable).toBe(true);
  });

  it('respects zoomOverride outside fit mode and ignores it in fit mode', () => {
    const zoomed = computeViewportGeometry({
      mode: 'actual',
      videoWidth: 1920,
      videoHeight: 1080,
      stageWidth: 1280,
      stageHeight: 720,
      zoomOverride: 1.5,
    });
    expect(zoomed.zoom).toBe(1.5);
    expect(zoomed.width).toBe(2880);
    expect(zoomed.height).toBe(1620);

    const fitIgnored = computeViewportGeometry({
      mode: 'fit',
      videoWidth: 1920,
      videoHeight: 1080,
      stageWidth: 1280,
      stageHeight: 720,
      zoomOverride: 2.0,
    });
    expect(fitIgnored.width).toBe(1280);
    expect(fitIgnored.height).toBe(720);
  });
});

describe('smart screen panning', () => {
  it('keeps deadzone [0.15, 0.85] completely stationary and ramps quadratically at edges', () => {
    expect(computeEdgePanVelocity(0.5)).toBe(0);
    expect(computeEdgePanVelocity(0.15)).toBe(0);
    expect(computeEdgePanVelocity(0.85)).toBe(0);

    expect(computeEdgePanVelocity(0)).toBe(-1);
    expect(computeEdgePanVelocity(1)).toBe(1);

    const midLeft = computeEdgePanVelocity(0.075);
    expect(midLeft).toBeCloseTo(-0.25, 4);

    const midRight = computeEdgePanVelocity(0.925);
    expect(midRight).toBeCloseTo(0.25, 4);
  });

  it('maps proportional scroll cleanly with 5% edge margin', () => {
    expect(computeProportionalScroll(0, 3000)).toBe(0);
    expect(computeProportionalScroll(0.05, 3000)).toBe(0);
    expect(computeProportionalScroll(0.5, 3000)).toBeCloseTo(1500, 4);
    expect(computeProportionalScroll(0.95, 3000)).toBe(3000);
    expect(computeProportionalScroll(1, 3000)).toBe(3000);
  });
});

describe('ultrawide Surround segments', () => {
  it('detects 0, 2, and 3 segments by aspect ratio', () => {
    expect(detectUltrawideSegments(1920, 1080)).toBe(0);
    expect(detectUltrawideSegments(2560, 1440)).toBe(0);
    expect(detectUltrawideSegments(3840, 1080)).toBe(2);
    expect(detectUltrawideSegments(5760, 1080)).toBe(3);
    expect(detectUltrawideSegments(7680, 1440)).toBe(3);
  });

  it('computes accurate segment scroll offsets for 3-monitor Surround', () => {
    expect(computeSegmentScrollLeft(0, 3, 5333, 1920)).toBe(0);
    expect(computeSegmentScrollLeft(1, 3, 5333, 1920)).toBe(1707);
    expect(computeSegmentScrollLeft(2, 3, 5333, 1920)).toBe(3413);
  });
});
