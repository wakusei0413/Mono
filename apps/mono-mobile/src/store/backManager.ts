import { useEffect, useRef } from 'react';
import { BackHandler } from 'react-native';

/** Back goes to the topmost of what is open, however late the others were drawn again. */
export const Level = { Page: 0, Screen: 1, Player: 2, Settings: 3, Plugins: 4, Layer: 5 } as const;

type BackEntry = { level: number; run: () => void };

const backs: BackEntry[] = [];

/** Dispatches hardware back press to the highest-priority (most recently registered on ties) handler. */
export function handleBackPress(): boolean {
  let top: BackEntry | null = null;
  for (const back of backs) {
    if (!top || back.level >= top.level) top = back;
  }
  if (!top) return false;
  top.run();
  return true;
}

/** Registers the single global BackHandler listener and returns a cleanup callback. */
export function attachBackHandler(): () => void {
  const sub = BackHandler.addEventListener('hardwareBackPress', handleBackPress);
  return () => sub.remove();
}

export function registerBack(level: number, run: () => void): () => void {
  const entry: BackEntry = { level, run };
  backs.push(entry);
  return () => {
    const idx = backs.indexOf(entry);
    if (idx !== -1) backs.splice(idx, 1);
  };
}

export function useBack(level: number, enabled: boolean, run: () => void) {
  const latest = useRef(run);
  useEffect(() => {
    latest.current = run;
  });
  useEffect(() => {
    if (!enabled) return;
    return registerBack(level, () => latest.current());
  }, [level, enabled]);
}

/** Test-only helper. */
export function __clearBackHandlersForTests() {
  backs.length = 0;
}
