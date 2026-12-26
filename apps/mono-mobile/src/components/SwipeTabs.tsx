import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { StyleSheet, useWindowDimensions, View } from 'react-native';
import { GestureDetector, usePanGesture } from 'react-native-gesture-handler';
import Animated, {
  Easing,
  useAnimatedReaction,
  useAnimatedStyle,
  useSharedValue,
  withSpring,
  withTiming,
  type SharedValue,
} from 'react-native-reanimated';
import { scheduleOnRN, scheduleOnUI } from 'react-native-worklets';
import { spring, tuning } from '../tuning';

/** Safety ceiling for panel handover after React commits the switched tab's list rows. */
const HANDOVER_MAX_MS = 120;
/** Approximate height of a list row. */
const ROW = 62;

/**
 * Tabs whose rows lie in one list under a header that scrolls with them, where a pager has no place.
 * Only mounts the single incoming tab panel while swiping or transitioning, keeping hidden tabs zero-cost.
 */
export function useSwipeTabs({
  current,
  count,
  y,
  enabled = true,
  onChange,
  scrollTo,
  panel,
}: {
  current: number;
  count: number;
  y: SharedValue<number>;
  enabled?: boolean;
  onChange: (at: number) => void;
  scrollTo: (offset: number) => void;
  /** The first `rows` rows of a tab. */
  panel: (at: number, rows: number) => ReactNode;
}) {
  const { width, height } = useWindowDimensions();
  const x = useSharedValue(0);
  const at = useSharedValue(current);
  const to = useSharedValue(current);
  const busy = useSharedValue(false);
  /** Where the rows start in the list, and how far it scrolls until the tabs reach the bar. */
  const start = useSharedValue(0);
  const pin = useSharedValue(0);
  /** Optimistic tab highlight ahead of list handover. */
  const [pendingSelected, setPendingSelected] = useState<number | null>(null);
  const selected = pendingSelected ?? current;
  /** The single panel currently being dragged or transitioned into view. */
  const [incomingTab, setIncomingTab] = useState<number | null>(null);
  /** The tabs stay below the bar, also above a few rows only. */
  const [pinned, setPinned] = useState(false);

  const wanted = useRef<number | null>(null);
  const latest = useRef({ onChange, scrollTo });
  useLayoutEffect(() => {
    latest.current = { onChange, scrollTo };
  });

  // Reset sticky filler cleanly once the user scrolls back above the tab bar.
  useAnimatedReaction(
    () => y.value > pin.value,
    (isPinned, wasPinned) => {
      if (!isPinned && wasPinned) scheduleOnRN(setPinned, false);
    },
  );

  const setIncoming = useCallback((next: number | null) => {
    setIncomingTab((prev) => (prev === next ? prev : next));
  }, []);

  const choose = useCallback((next: number) => {
    setPendingSelected(next);
  }, []);

  const arrived = useCallback(
    (next: number) => {
      setPinned(y.value > pin.value);
      latest.current.onChange(next);
    },
    [y, pin],
  );

  const resetToRest = useCallback(() => {
    'worklet';
    x.set(0);
    to.set(at.value);
    busy.set(false);
    scheduleOnRN(setIncoming, null);
  }, [x, to, at, busy, setIncoming]);

  const go = useCallback(
    (next: number) => {
      'worklet';
      if (busy.value) return;
      if (next === at.value || next < 0 || next >= count) {
        x.set(
          withSpring(0, spring(), (finished) => {
            if (finished) {
              to.set(at.value);
              scheduleOnRN(setIncoming, null);
            }
          }),
        );
        return;
      }
      busy.set(true);
      to.set(next);
      scheduleOnRN(setIncoming, next);
      scheduleOnRN(choose, next);
      x.set(
        withTiming(next > at.value ? -width : width, { duration: 210, easing: Easing.out(Easing.cubic) }, (finished) => {
          if (finished) scheduleOnRN(arrived, next);
          else resetToRest();
        }),
      );
    },
    [at, to, x, busy, count, width, setIncoming, choose, arrived, resetToRest],
  );

  const tap = useCallback(
    (next: number) => {
      if (busy.value) wanted.current = next;
      else go(next);
    },
    [busy, go],
  );

  // Handover: once React commits `current`, swap panel off on the UI thread after two frames (or safety timeout).
  useEffect(() => {
    if (at.value === current && !busy.value) return;
    if (y.value > pin.value) latest.current.scrollTo(pin.value);

    let done = false;
    let raf1 = 0;
    let raf2 = 0;
    let queuedTapTimer = 0;

    const complete = () => {
      if (done) return;
      done = true;
      cancelAnimationFrame(raf1);
      cancelAnimationFrame(raf2);
      clearTimeout(fallbackTimer);
      scheduleOnUI(() => {
        'worklet';
        at.set(current);
        to.set(current);
        x.set(0);
        busy.set(false);
      });
      setPendingSelected(null);
      setIncomingTab(null);
      const next = wanted.current;
      wanted.current = null;
      if (next !== null && next !== current) {
        queuedTapTimer = setTimeout(() => go(next), 16) as unknown as number;
      }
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
      clearTimeout(queuedTapTimer);
    };
  }, [current, at, to, x, busy, y, pin, go]);

  // One gesture and one style for all rows: creating them per row slows down scrolling.
  const inside = useSharedValue(false);
  const swipe = usePanGesture({
    enabled,
    activeOffsetX: [-18, 18],
    failOffsetY: [-14, 14],
    onBegin: (e) => {
      'worklet';
      inside.set(e.y > start.value - y.value);
    },
    onUpdate: (e) => {
      'worklet';
      if (busy.value || !inside.value) return;
      const next = e.translationX < 0 ? at.value + 1 : at.value - 1;
      const none = next < 0 || next >= count;
      const target = none ? at.value : next;
      if (to.value !== target) {
        to.set(target);
        scheduleOnRN(setIncoming, none ? null : target);
      }
      // Past the first and the last it only gives a little.
      x.set(none ? e.translationX / 4 : e.translationX);
    },
    onDeactivate: (e) => {
      'worklet';
      if (!inside.value) return;
      inside.set(false);
      if (busy.value) return;
      if (Math.abs(x.value) < 0.5) {
        resetToRest();
        return;
      }
      const flick = Math.abs(e.velocityX) > tuning.flick;
      const by = flick ? -Math.sign(e.velocityX) : Math.abs(e.translationX) > width / 3 ? -Math.sign(e.translationX) : 0;
      // A flick back to where it came from is no change.
      go(by && by === -Math.sign(e.translationX) ? at.value + by : at.value);
    },
    onFinalize: () => {
      'worklet';
      inside.set(false);
    },
  });

  const slide = useAnimatedStyle(() => ({ transform: [{ translateX: x.value }] }));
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
    enabled && incomingTab !== null ? (
      <View pointerEvents="none" importantForAccessibility="no-hide-descendants" style={[StyleSheet.absoluteFill, { overflow: 'hidden' }]}>
        <Panel tab={incomingTab} x={x} at={at} to={to} y={y} start={start} pin={pin}>
          {panel(incomingTab, rows)}
        </Panel>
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
  const filler = (length: number) => <View style={{ height: pinned ? Math.max(0, height - length * ROW) : 0 }} />;

  return { row, around, tap, selected, panels, measure, filler };
}

function Panel({
  tab,
  x,
  at,
  to,
  y,
  start,
  pin,
  children,
}: {
  tab: number;
  x: SharedValue<number>;
  at: SharedValue<number>;
  to: SharedValue<number>;
  y: SharedValue<number>;
  start: SharedValue<number>;
  pin: SharedValue<number>;
  children: ReactNode;
}) {
  const { width } = useWindowDimensions();
  const place = useAnimatedStyle(() => {
    const beside = tab === to.value && tab !== at.value;
    if (!beside) return { opacity: 0, transform: [{ translateX: width }, { translateY: 0 }] };
    return {
      opacity: 1,
      transform: [{ translateX: Math.sign(tab - at.value) * width + x.value }, { translateY: start.value - Math.min(y.value, pin.value) }],
    };
  });
  return <Animated.View style={[{ position: 'absolute', left: 0, right: 0, top: 0 }, place]}>{children}</Animated.View>;
}
