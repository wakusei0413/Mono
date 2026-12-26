import { createContext, startTransition, useContext, useEffect, useState, type ReactNode } from 'react';
import Animated, { FadeIn } from 'react-native-reanimated';
import { useMotion } from '../store/coreStore';

/** How far a page has come: it slides in, its rows are there, its native controls may follow. */
export const Stage = { Sliding: 0, Rows: 1, Settled: 2 } as const;
type At = (typeof Stage)[keyof typeof Stage];

/** By then all but the last two pixels of the slide are done (ms). */
const SLIDE = 260;
const CONTROLS_AFTER = 90;

/** `null` outside of a page that slides in. */
const ArrivalContext = createContext<At | null>(null);

/** What is not part of a page that slides in is always settled. */
export const useArrival = (): At => useContext(ArrivalContext) ?? Stage.Settled;

/**
 * Around a page that slides in. Views are created on the thread that moves the page, so all that
 * is costly to create waits until the page stands.
 */
export function Arrival({ children }: { children: ReactNode }) {
  const motion = useMotion();
  const [stage, setStage] = useState<At>(motion ? Stage.Sliding : Stage.Rows);
  useEffect(() => {
    if (stage === Stage.Settled) return;
    const timer = setTimeout(
      () => {
        if (stage === Stage.Sliding) setStage(Stage.Rows);
        else startTransition(() => setStage(Stage.Settled));
      },
      stage === Stage.Sliding ? SLIDE : CONTROLS_AFTER,
    );
    return () => clearTimeout(timer);
  }, [stage]);
  return <ArrivalContext.Provider value={stage}>{children}</ArrivalContext.Provider>;
}

/** Whether the rows of a list are its first ones. */
export const FirstRows = createContext(false);

/** A row that fades in with the first ones of its list; those that scrolling brings are just there. */
export function Appearing({ children }: { children: ReactNode }) {
  const first = useContext(FirstRows);
  const [fades] = useState(first);
  return fades ? <Animated.View entering={FadeIn.duration(160)}>{children}</Animated.View> : children;
}

const line = createLine((run) => setTimeout(run, 24));

/**
 * Whether a native control may be created. On a page that slid in they take turns, with a frame between
 * them, also those that come later with what was loaded: each one starts a Compose of its own, and all of them at once would hold up a finger that scrolls.
 */
export function useTurn(): { ready: boolean; waited: boolean } {
  const stage = useContext(ArrivalContext);
  const settled = stage === null || stage === Stage.Settled;
  const [waited] = useState(stage !== null);
  const [called, setCalled] = useState(false);
  useEffect(() => {
    if (waited && settled) return line(() => setCalled(true));
  }, [waited, settled]);
  return { ready: waited ? called : settled, waited };
}

/** Runs what is put into it one by one, each after a `pause`. Returns how to leave the line. */
function createLine(pause: (run: () => void) => void) {
  const waiting = new Set<() => void>();
  let running = false;
  const next = () => {
    const [first] = waiting;
    if (!first) {
      running = false;
      return;
    }
    waiting.delete(first);
    first();
    pause(next);
  };
  return (run: () => void) => {
    waiting.add(run);
    if (!running) {
      running = true;
      pause(next);
    }
    return () => {
      waiting.delete(run);
    };
  };
}
