import { expect, it } from 'vitest';
import { lineAt, untilNextLine } from '../utils/lyrics';

const lines = [{ startMs: 1000 }, { startMs: 2000 }, { startMs: 5000 }];

it('finds the line being sung', () => {
  expect([0, 1000, 1999, 2000, 9000].map((at) => lineAt(lines, at))).toEqual([-1, 0, 0, 1, 2]);
  expect(lineAt([{ startMs: 0 }, { startMs: 0 }], 4000)).toBe(-1);
});

it('waits for the next one', () => {
  expect(untilNextLine(lines, 1500)).toBe(500);
  expect(untilNextLine(lines, 5000)).toBeNull();
});
