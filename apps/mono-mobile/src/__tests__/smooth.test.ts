import { describe, expect, it, vi } from 'vitest';
import { framesOf, summary } from '../../scripts/perf.mjs';
import icons from '../shared/icons.json';
import type { Track } from '../types/core';
import { joined } from '../utils/icon';
import { progressStep, untilNextSecond } from '../utils/playback';
import { SearchTexts } from '../utils/searchTexts';

describe('joined icons', () => {
  it('leaves one path per look', () => {
    for (const [name, paths] of Object.entries(icons)) {
      expect(joined(paths), name).toHaveLength(1);
    }
  });

  it('starts every part where it did, with relative lines after it', () => {
    const path = (d: string) => ({ d, fill: false, stroke: 2, transform: '' });
    expect(joined([path('M1 1h2'), path('m12 19-7-7 7-7')])[0].d).toBe('M1 1h2M12 19l-7-7 7-7');
    expect(joined([path('M1 1h2'), path('m6,9 6,6 6,-6')])[0].d).toBe('M1 1h2M6 9l6,6 6,-6');
    expect(joined([path('M1 1h2'), path('m11 7.601-5.99 6v2')])[0].d).toBe('M1 1h2M11 7.601l-5.99 6v2');
    expect(joined([path('M1 1h2'), path('m5 8h3')])[0].d).toBe('M1 1h2M5 8h3');
    expect(joined([path('M1 1'), { ...path('M2 2'), stroke: 0 }])).toHaveLength(2);
    expect(joined([path('M1 1'), { ...path('M2 2'), transform: 'scale(2)' }])).toHaveLength(2);
  });
});

describe('clocks', () => {
  it('ticks when the next second begins, at any speed', () => {
    expect(untilNextSecond(1200, 1)).toBe(800);
    expect(untilNextSecond(1200, 2)).toBe(400);
    expect(untilNextSecond(5000, 1)).toBe(1000);
    expect(untilNextSecond(999, 1)).toBe(50);
  });

  it('moves the progress line by about a pixel', () => {
    expect(progressStep(240000, 1000)).toBe(240);
    expect(progressStep(20000, 1000)).toBe(100);
    expect(progressStep(36e5, 1000)).toBe(1000);
    expect(progressStep(0, 1000)).toBe(1000);
  });
});

describe('SearchTexts', () => {
  const tracks = Array.from({ length: 7 }, (_, at) => ({ name: `N${at}`, artists: 'A', album: 'B', alias: null }) as Track);

  it('spells in parts and each song once', () => {
    const spell = vi.fn((texts: string[]) => texts.map((text) => `py-${text.split('\n')[0]}`));
    const texts = new SearchTexts(tracks, spell);
    expect(texts.plain[0]).toBe('n0\na\nb\n');
    expect(texts.spellSome(3)).toBe(true);
    expect(texts.spelled()).toHaveLength(7);
    expect(texts.spelled()[6]).toBe('n6\na\nb\n\npy-n6');
    expect(texts.spellSome(3)).toBe(false);
    expect(spell.mock.calls.map(([part]) => part.length)).toEqual([3, 4]);
  });
});

describe('frame times', () => {
  const dump = (rows: number[][]) =>
    `Window: x\n---PROFILEDATA---\nFlags,FrameTimelineVsyncId,IntendedVsync,FrameDeadline,FrameCompleted,\n${rows.map((row) => `${row.join(',')},`).join('\n')}\n---PROFILEDATA---\n`;
  const ms = (value: number) => 1e9 + value * 1e6;
  const frame = (start: number, took: number, flags = 0) => [flags, 1, ms(start), ms(start + 16), ms(start + took)];

  it('counts late frames and leaves pauses out of the frame rate', () => {
    const smooth = Array.from({ length: 50 }, (_, at) => frame(at * 10, 8));
    const again = Array.from({ length: 50 }, (_, at) => frame(5000 + at * 10, 8));
    const found = summary([...framesOf(dump([frame(-50, 400, 1), ...smooth])), ...framesOf(dump([...smooth, ...again]))]);
    expect(found).toMatchObject({ frames: 100, late: 0, severe: 0 });
    expect(found.fps).toBeCloseTo(100);
  });

  it('counts a freeze as time in which something should have moved', () => {
    const found = summary(framesOf(dump([frame(0, 8), frame(10, 500), frame(510, 8), frame(520, 8)])));
    expect(found).toMatchObject({ late: 25, severe: 25 });
    expect(found.fps).toBeCloseTo(3 / 0.52);
  });
});
