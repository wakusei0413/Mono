import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { whenIdle } from '../utils/idle';

const queued = new Map<object, () => void>();

beforeEach(() => {
  vi.useFakeTimers();
  queued.clear();
  // As React Native has them.
  vi.stubGlobal('requestIdleCallback', (run: () => void) => {
    const handle = {};
    queued.set(handle, run);
    return handle;
  });
  vi.stubGlobal('cancelIdleCallback', (handle: unknown) => {
    if (typeof handle !== 'object' || handle === null) throw new Error(`Value is a ${typeof handle}, expected an Object`);
    queued.delete(handle);
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it('can be called off before, while and after it waits for a quiet moment', () => {
  const run = vi.fn();
  whenIdle(run, 100)();
  vi.advanceTimersByTime(200);
  expect(queued.size).toBe(0);

  const waiting = whenIdle(run, 100);
  vi.advanceTimersByTime(200);
  expect(queued.size).toBe(1);
  waiting();
  expect(queued.size).toBe(0);
  expect(run).not.toHaveBeenCalled();

  const done = whenIdle(run);
  vi.advanceTimersByTime(1);
  queued.forEach((idle) => idle());
  expect(run).toHaveBeenCalledTimes(1);
  expect(done).not.toThrow();
});
