/**
 * Runs `run` once nothing else is going on, at the earliest after `delay` ms. Returns how to call it off,
 * at any time: React Native's handles are objects, and its `cancelIdleCallback` throws for anything else.
 */
export function whenIdle(run: () => void, delay = 0): () => void {
  let handle: ReturnType<typeof requestIdleCallback> | undefined;
  const timer = setTimeout(() => {
    handle = requestIdleCallback(() => {
      handle = undefined;
      run();
    });
  }, delay);
  return () => {
    clearTimeout(timer);
    if (handle !== undefined) cancelIdleCallback(handle);
    handle = undefined;
  };
}
