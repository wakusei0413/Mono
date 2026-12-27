import { expect, it } from 'vitest';
import { endOf, project, rubber, soft } from '../utils/fluid';

it('projects as a scroll view decelerates', () => {
  expect(project(1000)).toBeCloseTo(499, 0);
  expect(project(-1000)).toBeCloseTo(-499, 0);
  expect(project(0)).toBe(0);
});

it('gives way less and less past an edge, and never more than the size', () => {
  expect(rubber(10, 100)).toBeGreaterThan(rubber(20, 100) - rubber(10, 100));
  expect(rubber(1e6, 100)).toBeLessThan(100);
  expect(rubber(-10, 100)).toBe(-rubber(10, 100));
  expect(soft(0.4, 0, 1, 0.2)).toBe(0.4);
  expect(soft(1.1, 0, 1, 0.2)).toBeGreaterThan(1);
  expect(soft(1.1, 0, 1, 0.2)).toBeLessThan(1.1);
});

it('lets go to where it was heading', () => {
  // Resting: the nearer end.
  expect(endOf(0.4, 0, 1)).toBe(0);
  expect(endOf(0.6, 0, 1)).toBe(1);
  // Too slow for a flick, but still on its way.
  expect(endOf(0.4, 0.5, 1)).toBe(1);
  expect(endOf(0.6, -0.5, 1)).toBe(0);
  // A flick back wins over the way that was made.
  expect(endOf(0.9, -1.2, 1)).toBe(0);
  expect(endOf(0.1, 1.2, 1)).toBe(1);
});
