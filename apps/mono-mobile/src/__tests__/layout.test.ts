import { describe, expect, it } from 'vitest';
import { computePlayerLayout } from '../features/player/layout';

describe('computePlayerLayout', () => {
  it('computes finite positive geometry for standard, tall, and compact split-screen viewports', () => {
    const viewports = [
      { size: { width: 390, height: 844 }, insets: { top: 44, bottom: 34 } },
      { size: { width: 412, height: 915 }, insets: { top: 28, bottom: 24 } },
      { size: { width: 360, height: 420 }, insets: { top: 0, bottom: 0 } },
      { size: { width: 320, height: 300 }, insets: { top: 24, bottom: 24 } },
    ];

    for (const { size, insets } of viewports) {
      const layout = computePlayerLayout(size, insets);
      expect(layout.cover).toBeGreaterThanOrEqual(120);
      expect(Number.isFinite(layout.inset)).toBe(true);
      expect(Number.isFinite(layout.coverTop)).toBe(true);
      expect(Number.isFinite(layout.metaTop)).toBe(true);
      expect(Number.isFinite(layout.seekTop)).toBe(true);
      expect(Number.isFinite(layout.miniTop)).toBe(true);
      expect(layout.free).toBeGreaterThanOrEqual(0);
      expect(layout.stage).toBeGreaterThan(layout.cover);
    }
  });
});
