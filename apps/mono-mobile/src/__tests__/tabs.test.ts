import { expect, it } from 'vitest';
import { landing, nextToMake } from '../utils/tabs';

it('makes every tab, the current one too: a swipe back needs it', () => {
  const orderFrom = (current: number, count: number) => {
    const made: number[] = [];
    for (let next = nextToMake(current, count, made); next !== null; next = nextToMake(current, count, made)) made.push(next);
    return made;
  };
  expect(orderFrom(0, 4)).toEqual([1, 0, 2, 3]);
  expect(orderFrom(1, 4)).toEqual([0, 2, 1, 3]);
  expect(orderFrom(0, 2)).toEqual([1, 0]);
});

it('adds up quick swipes: each goes on from the tab the last one was heading for', () => {
  expect(landing(0.4, 0, 1, 1, 4)).toBe(1);
  // Taken again before it arrived at 1.
  expect(landing(0.9, 1, 1, 1, 4)).toBe(2);
  expect(landing(1.7, 2, 1, 1, 4)).toBe(3);
  expect(landing(2.8, 3, 1, 1, 4)).toBe(3);
  expect(landing(0.5, 1, -1, -1, 4)).toBe(0);
});

it('decides a slow swipe by the way it went', () => {
  expect(landing(0.2, 0, 1, 0, 4)).toBe(0);
  expect(landing(0.4, 0, 1, 0, 4)).toBe(1);
  expect(landing(1, 1, 1, 0, 4)).toBe(1);
  expect(landing(0.1, 1, -1, 0, 4)).toBe(0);
  // A flick back.
  expect(landing(0.6, 0, 1, -1, 4)).toBe(0);
});
