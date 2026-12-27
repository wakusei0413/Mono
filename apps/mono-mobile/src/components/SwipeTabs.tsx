import { startTransition, useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { StyleSheet, useWindowDimensions, View } from 'react-native';
import { GestureDetector, usePanGesture } from 'react-native-gesture-handler';
import Animated, {
  useAnimatedReaction,
  useAnimatedStyle,
  useSharedValue,
  withSpring,
  type SharedValue,
} from 'react-native-reanimated';
import { scheduleOnRN, scheduleOnUI } from 'react-native-worklets';
import { usePageRoom } from '../hooks/useWide';
import { swift, tuning } from '../tuning';
import { project, soft } from '../utils/fluid';
import { whenIdle } from '../utils/idle';
import { landing, nextToMake } from '../utils/tabs';

/** Safety ceiling for panel handover after React commits the switched tab's list rows. */
const HANDOVER_MAX_MS = 120;
/** So long the finger may be away between two swipes before the list turns to the tab in sight (ms). */
const REST = 160;
/** `at` while the list changes its rows: panels show every tab, the one it leaves as well. */
const NONE = -1;
/** Approximate height of a list row. */
const ROW = 62;

/**
 * Tabs whose rows lie in one list under a header that scrolls with them, where a pager has no place.
 * The first screen of every tab is made while nothing else is going on and stays, invisible: made when
 * the finger already moves, it would come in late and hold up the list.
 *
 * `pos` is where the view stands among the tabs, as in a pager, and belongs to the finger at any time. The
 * list shows one tab, `at`, and only follows when the finger rests: changing its rows takes several frames.
 */
export function useSwipeTabs({
  current,
  count,
  y,
  enabled = true,
  ahead = true,
  onChange,
  scrollTo,
  panel,
}: {
  current: number;
  count: number;
  y: SharedValue<number>;
  enabled?: boolean;
  /** The panels may be made before they are asked for. */
  ahead?: boolean;
  onChange: (at: number) => void;
  scrollTo: (offset: number) => void;
  /** The first `rows` rows of a tab. */
  panel: (at: number, rows: number) => ReactNode;
}) {
  const { width } = usePageRoom();
  const { height } = useWindowDimensions();
  /** Between which tabs the view stands: 1.5 is halfway from the second to the third. */
  const pos = useSharedValue(current);
  /** The tab it is on its way to, or has come to. */
  const goal = useSharedValue(current);
  /** The tab whose rows are in the list. */
  const at = useSharedValue(current);
  /** A tap on a tab far away puts the one in sight right beside it for the way: which one, and where. */
  const guest = useSharedValue(NONE);
  const guestAt = useSharedValue(NONE);
  /** Where the rows start in the list, and how far it scrolls until the tabs reach the bar. */
  const start = useSharedValue(0);
  const pin = useSharedValue(0);
  /** Optimistic tab highlight ahead of list handover. */
  const [pendingSelected, setPendingSelected] = useState<number | null>(null);
  const selected = pendingSelected ?? current;
  /** The tabs whose panels are there. */
  const [made, setMade] = useState<number[]>([]);
  /** The tabs stay below the bar, also above a few rows only. */
  const [pinned, setPinned] = useState(false);

  /** The tab the view came to rest on, which the list has not turned to yet. */
  const landed = useRef<number | null>(null);
  /** A finger is on the rows. */
  const held = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  /** The tab the list was told to turn to, until its rows are there. */
  const asked = useRef<number | null>(null);
  const handed = useRef({ tab: current, due: false });
  const latest = useRef({ current, enabled, onChange, scrollTo });
  useLayoutEffect(() => {
    latest.current = { current, enabled, onChange, scrollTo };
  });

  // Reset sticky filler cleanly once the user scrolls back above the tab bar.
  useAnimatedReaction(
    () => y.get() > pin.get(),
    (isPinned, wasPinned) => {
      if (!isPinned && wasPinned) scheduleOnRN(setPinned, false);
    },
  );

  const make = useCallback((next: number) => {
    setMade((prev) => (prev.includes(next) ? prev : [...prev, next]));
  }, []);

  // One after the other.
  useEffect(() => {
    if (!enabled || !ahead) return;
    const next = nextToMake(current, count, made);
    if (next === null) return;
    return whenIdle(() => startTransition(() => make(next)), 250);
  }, [enabled, ahead, count, current, made, make]);

  const choose = useCallback((next: number) => {
    landed.current = null;
    setPendingSelected(next);
  }, []);

  /** Has the list turn to where the view came to rest. */
  const turn = useCallback(() => {
    clearTimeout(timer.current);
    // One after the other: the end of the last change comes back here.
    if (landed.current === null || asked.current !== null || handed.current.due) return;
    const next = landed.current;
    landed.current = null;
    const { current: shown, enabled: swipes } = latest.current;
    if (next === shown || !swipes) {
      setPendingSelected(null);
      if (next !== shown) {
        scheduleOnUI(() => {
          'worklet';
          goal.set(shown);
          pos.set(shown);
        });
      }
      return;
    }
    asked.current = next;
    make(shown);
    setPinned(y.get() > pin.get());
    scheduleOnUI(() => {
      'worklet';
      at.set(NONE);
    });
    latest.current.onChange(next);
  }, [at, pos, goal, y, pin, make]);

  const land = useCallback(
    (next: number) => {
      landed.current = next;
      clearTimeout(timer.current);
      if (!held.current) timer.current = setTimeout(turn, REST);
    },
    [turn],
  );

  /** The finger is back: what the list has to do waits until it is known what for. */
  const hold = useCallback(() => {
    held.current = true;
    clearTimeout(timer.current);
  }, []);
  /** After a tap or a scroll the list is needed now; a swipe has yet to land. */
  const release = useCallback(
    (swiped: boolean) => {
      held.current = false;
      if (!swiped) turn();
    },
    [turn],
  );
  useEffect(() => () => clearTimeout(timer.current), []);

  const go = useCallback(
    (next: number, velocity = 0) => {
      'worklet';
      goal.set(next);
      scheduleOnRN(make, next);
      scheduleOnRN(choose, next);
      pos.set(
        withSpring(next, swift(velocity), (finished) => {
          // Otherwise the finger or another tap has taken over.
          if (!finished) return;
          guest.set(NONE);
          scheduleOnRN(land, next);
        }),
      );
    },
    [pos, goal, guest, make, choose, land],
  );

  const tap = useCallback(
    (next: number) => {
      clearTimeout(timer.current);
      scheduleOnUI(() => {
        'worklet';
        const from = goal.get();
        if (next === from) {
          go(next);
          return;
        }
        guest.set(NONE);
        // The tabs between would only flash by.
        if (Math.abs(next - from) > 1) {
          const beside = next - Math.sign(next - from);
          guest.set(from);
          guestAt.set(beside);
          pos.set(beside + Math.max(-1, Math.min(1, pos.get() - from)));
        }
        go(next);
      });
    },
    [pos, goal, guest, guestAt, go],
  );

  // Once React has committed the rows of `current`, the list takes them over from the panel after two frames
  // (or the safety timeout). Only for a tab that did change: any other run would disturb a swipe under way.
  useEffect(() => {
    if (handed.current.tab !== current) handed.current = { tab: current, due: true };
    if (!handed.current.due) return;
    if (y.get() > pin.get()) latest.current.scrollTo(pin.get());

    // Chosen elsewhere, the view has to go there; chosen by a swipe, it may already be on its way on.
    const own = asked.current === current;
    if (!own) {
      clearTimeout(timer.current);
      landed.current = null;
    }
    let done = false;
    let raf1 = 0;
    let raf2 = 0;

    const complete = () => {
      if (done) return;
      done = true;
      cancelAnimationFrame(raf1);
      cancelAnimationFrame(raf2);
      clearTimeout(fallbackTimer);
      handed.current.due = false;
      asked.current = null;
      scheduleOnUI(() => {
        'worklet';
        at.set(current);
        if (own) return;
        guest.set(NONE);
        goal.set(current);
        pos.set(current);
      });
      setPendingSelected((prev) => (own && prev !== current ? prev : null));
      if (landed.current !== null) land(landed.current);
    };

    raf1 = requestAnimationFrame(() => {
      raf2 = requestAnimationFrame(complete);
    });
    const fallbackTimer = setTimeout(complete, HANDOVER_MAX_MS);

    return () => {
      done = true;
      cancelAnimationFrame(raf1);
      cancelAnimationFrame(raf2);
      clearTimeout(fallbackTimer);
    };
  }, [current, at, pos, goal, guest, y, pin, land]);

  // One gesture and one style for all rows: creating them per row slows down scrolling.
  const inside = useSharedValue(false);
  /** The finger moves the view, which stood at `from` when its translation was `grip`. */
  const moving = useSharedValue(false);
  const from = useSharedValue(0);
  const grip = useSharedValue(0);
  /** The neighbour the finger last went for. */
  const toward = useSharedValue(NONE);
  const swipe = usePanGesture({
    enabled,
    activeOffsetX: [-18, 18],
    failOffsetY: [-14, 14],
    onBegin: (e) => {
      'worklet';
      inside.set(e.y > start.get() - y.get());
      moving.set(false);
      if (inside.get()) scheduleOnRN(hold);
    },
    onUpdate: (e) => {
      'worklet';
      if (!inside.get()) return;
      if (!moving.get()) {
        moving.set(true);
        toward.set(NONE);
        grip.set(e.translationX);
        if (guest.get() !== NONE) {
          guest.set(NONE);
          from.set(goal.get());
        } else {
          from.set(pos.get());
        }
      }
      const next = from.get() - (e.translationX - grip.get()) / width;
      const last = count - 1;
      const target = next > goal.get() ? goal.get() + 1 : goal.get() - 1;
      if (toward.get() !== target && target >= 0 && target <= last) {
        toward.set(target);
        scheduleOnRN(make, target);
      }
      // Past the first and the last it only gives a little.
      pos.set(soft(next, 0, last, tuning.give));
    },
    onDeactivate: (e) => {
      'worklet';
      if (!moving.get()) return;
      const flick = Math.abs(e.velocityX) > tuning.flick ? -Math.sign(e.velocityX) : 0;
      const velocity = -e.velocityX / width;
      // Where it would come to rest, a tab further at the most.
      const rest = Math.max(goal.get() - 1, Math.min(goal.get() + 1, pos.get() + project(velocity)));
      go(landing(rest, goal.get(), Math.sign(grip.get() - e.translationX), flick, count), velocity);
    },
    onFinalize: () => {
      'worklet';
      if (inside.get()) scheduleOnRN(release, moving.get());
      inside.set(false);
      moving.set(false);
    },
  });

  const slide = useAnimatedStyle(() => ({
    transform: [{ translateX: at.get() === NONE ? width * 2 : (slot(at.get(), guest.get(), guestAt.get()) - pos.get()) * width }],
  }));
  const row = useCallback((children: ReactNode) => <Animated.View style={slide}>{children}</Animated.View>, [slide]);
  const around = (list: ReactNode) => (
    <GestureDetector gesture={swipe}>
      <View collapsable={false} style={{ flex: 1 }}>
        {list}
      </View>
    </GestureDetector>
  );

  const rows = Math.ceil(height / ROW);
  const panels =
    enabled && made.length > 0 ? (
      <View pointerEvents="none" importantForAccessibility="no-hide-descendants" style={[StyleSheet.absoluteFill, { overflow: 'hidden' }]}>
        {made.map((tab) => (
          <Panel key={tab} tab={tab} pos={pos} at={at} guest={guest} guestAt={guestAt} y={y} start={start} pin={pin}>
            {panel(tab, rows)}
          </Panel>
        ))}
      </View>
    ) : null;

  /** Of the tabs in the list's header; `bar` covers its top. */
  const measure = useCallback(
    (layout: { y: number; height: number }, bar: number) => {
      start.set(layout.y + layout.height);
      pin.set(Math.max(0, layout.y - bar));
    },
    [start, pin],
  );

  /** Goes below `length` rows, so that they can stand under the bar. */
  const filler = useCallback(
    (length: number) => <View style={{ height: pinned ? Math.max(0, height - length * ROW) : 0 }} />,
    [pinned, height],
  );

  return { row, around, tap, selected, panels, measure, filler };
}

/** Where a tab stands: in its own place, or out of the way of a guest in it. */
function slot(tab: number, guest: number, guestAt: number): number {
  'worklet';
  if (guest === NONE) return tab;
  return tab === guest ? guestAt : tab === guestAt ? -10 : tab;
}

function Panel({
  tab,
  pos,
  at,
  guest,
  guestAt,
  y,
  start,
  pin,
  children,
}: {
  tab: number;
  pos: SharedValue<number>;
  at: SharedValue<number>;
  guest: SharedValue<number>;
  guestAt: SharedValue<number>;
  y: SharedValue<number>;
  start: SharedValue<number>;
  pin: SharedValue<number>;
  children: ReactNode;
}) {
  const { width } = usePageRoom();
  const place = useAnimatedStyle(() => {
    const off = slot(tab, guest.get(), guestAt.get()) - pos.get();
    if (tab === at.get() || Math.abs(off) >= 1) return { opacity: 0, transform: [{ translateX: width }, { translateY: 0 }] };
    return {
      opacity: 1,
      transform: [{ translateX: off * width }, { translateY: start.get() - Math.min(y.get(), pin.get()) }],
    };
  });
  return <Animated.View style={[{ position: 'absolute', left: 0, right: 0, top: 0 }, place]}>{children}</Animated.View>;
}
