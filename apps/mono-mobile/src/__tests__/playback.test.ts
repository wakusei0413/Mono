import { describe, expect, it } from 'vitest';
import type { Player } from '../types/core';
import { isActive, positionOf } from '../utils/playback';

const basePlayer = (overrides: Partial<Player> = {}): Player => ({
  track: null,
  state: 'PAUSED',
  positionMs: 10000,
  startsInMs: 0,
  durationMs: 60000,
  speed: 1,
  at: 1000,
  repeatMode: 'ALL',
  quality: null,
  substitute: null,
  likeCount: null,
  ...overrides,
});

describe('playback utils', () => {
  it('identifies active playback states', () => {
    expect(isActive(basePlayer({ state: 'PLAYING' }))).toBe(true);
    expect(isActive(basePlayer({ state: 'LOADING' }))).toBe(true);
    expect(isActive(basePlayer({ state: 'PAUSED' }))).toBe(false);
    expect(isActive(basePlayer({ state: 'IDLE' }))).toBe(false);
    expect(isActive(undefined)).toBe(false);
  });

  it('advances position only while playing and respects startsInMs, speed, and duration clamp', () => {
    expect(positionOf(basePlayer({ state: 'PAUSED' }), 5000)).toBe(10000);
    expect(positionOf(basePlayer({ state: 'PLAYING', startsInMs: 500, at: 1000 }), 1300)).toBe(10000);
    expect(positionOf(basePlayer({ state: 'PLAYING', startsInMs: 500, at: 1000, speed: 2 }), 2500)).toBe(12000);
    expect(positionOf(basePlayer({ state: 'PLAYING', positionMs: 58000, at: 1000 }), 9000)).toBe(60000);
    expect(positionOf(basePlayer({ state: 'PLAYING', positionMs: 58000, durationMs: 0, at: 1000 }), 9000)).toBe(66000);
  });
});
