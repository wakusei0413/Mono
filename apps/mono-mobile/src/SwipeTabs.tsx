import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { StyleSheet, useWindowDimensions, View } from 'react-native';
import { GestureDetector, usePanGesture } from 'react-native-gesture-handler';
import Animated, { Easing, useAnimatedStyle, useSharedValue, withSpring, withTiming, type SharedValue } from 'react-native-reanimated';
import { scheduleOnRN, scheduleOnUI } from 'react-native-worklets';
import { spring, tuning } from './tuning';

/** Until a list has surely drawn its new rows; the panel in front of them looks the same. */
const HANDOVER = 220;
/** Height of a row of a list, about. */
const ROW = 62;

/** `at` is the tab whose rows are in place, `to` the one beside it. */
type Tabs = { x: SharedValue<number>; at: SharedValue<number>; to: SharedValue<number> };

/**
 * Tabs whose rows lie in one list under a header that scrolls with them, where a pager has no place.
 * A swipe across the rows (each wrapped in `row`; the list in `around`) or `tap` changes the tab. The first rows of the other
 * tabs wait beside the list as `panels` and come in with the finger; once one is in place, the list
 * changes behind it and takes over. `y` is how far the list is scrolled.
 */
export function useSwipeTabs({ current, count, y, enabled = true, onChange, scrollTo, panel }: {
  current: number; count: number; y: SharedValue<number>; enabled?: boolean; onChange: (at: number) => void; scrollTo: (offset: number) => void;
  /** The first `rows` rows of a tab. */ panel: (at: number, rows: number) => ReactNode;
}) {
  const { width, height } = useWindowDimensions();
  const x = useSharedValue(0);
  const at = useSharedValue(current);
  const to = useSharedValue(current);
  const busy = useSharedValue(false);
  /** Where the rows start in the list, and how far it scrolls until the tabs reach the bar. */
  const start = useSharedValue(0);
  const pin = useSharedValue(0);
  /** What the tabs show as chosen: ahead of the list. */
  const [selected, setSelected] = useState(current);
  /** The tabs stay below the bar, also above a few rows only. */
  const [pinned, setPinned] = useState(false);
  const [ready, setReady] = useState(false);
  const wanted = useRef<number | null>(null);
  const latest = useRef({ onChange, scrollTo });
  useLayoutEffect(() => { latest.current = { onChange, scrollTo }; });
  // The page itself comes first.
  useEffect(() => {
    if (!enabled) return;
    const timer = setTimeout(() => setReady(true), 450);
    return () => clearTimeout(timer);
  }, [enabled]);

  const choose = useCallback((next: number) => setSelected(next), []);
  const arrived = useCallback((next: number) => {
    setPinned(y.value > pin.value);
    latest.current.onChange(next);
  }, [y, pin]);
  const go = useCallback((next: number) => {
    'worklet';
    if (busy.value) return;
    if (next === at.value || next < 0 || next >= count) {
      x.value = withSpring(0, spring());
      return;
    }
    busy.value = true;
    to.value = next;
    scheduleOnRN(choose, next);
    x.value = withTiming(next > at.value ? -width : width, { duration: 210, easing: Easing.out(Easing.cubic) }, () => scheduleOnRN(arrived, next));
  }, [at, to, x, busy, count, width, choose, arrived]);
  const tap = useCallback((next: number) => {
    if (busy.value) wanted.current = next;
    else go(next);
  }, [busy, go]);

  useEffect(() => {
    setSelected(current);
    if (at.value === current && !busy.value) return;
    if (y.value > pin.value) latest.current.scrollTo(pin.value);
    const timer = setTimeout(() => {
      scheduleOnUI(() => {
        'worklet';
        // All at once: the panel leaves and the rows below it, which look the same, are in place.
        at.value = current;
        to.value = current;
        x.value = 0;
        busy.value = false;
      });
      const next = wanted.current;
      wanted.current = null;
      if (next !== null && next !== current) setTimeout(() => go(next), 32);
    }, HANDOVER);
    return () => clearTimeout(timer);
  }, [current, at, to, x, busy, y, pin, go]);

  // One gesture and one style for all rows: made anew for each they would slow down scrolling.
  const inside = useSharedValue(false);
  const swipe = usePanGesture({
    enabled,
    activeOffsetX: [-18, 18],
    failOffsetY: [-14, 14],
    onBegin: (e) => {
      'worklet';
      inside.value = e.y > start.value - y.value;
    },
    onUpdate: (e) => {
      'worklet';
      if (busy.value || !inside.value) return;
      const next = e.translationX < 0 ? at.value + 1 : at.value - 1;
      const none = next < 0 || next >= count;
      to.value = none ? at.value : next;
      // Past the first and the last it only gives a little.
      x.value = none ? e.translationX / 4 : e.translationX;
    },
    onDeactivate: (e) => {
      'worklet';
      if (!inside.value) return;
      const flick = Math.abs(e.velocityX) > tuning.flick;
      const by = flick ? -Math.sign(e.velocityX) : Math.abs(e.translationX) > width / 3 ? -Math.sign(e.translationX) : 0;
      // A flick back to where it came from is no change.
      go(by && by === -Math.sign(e.translationX) ? at.value + by : at.value);
    },
  });
  const slide = useAnimatedStyle(() => ({ transform: [{ translateX: x.value }] }));
  const row = useCallback((children: ReactNode) => <Animated.View style={slide}>{children}</Animated.View>, [slide]);
  const around = (list: ReactNode) => <GestureDetector gesture={swipe}><View collapsable={false} style={{ flex: 1 }}>{list}</View></GestureDetector>;
  const rows = Math.ceil(height / ROW);
  const panels = ready && enabled && (
    <View pointerEvents="none" importantForAccessibility="no-hide-descendants" style={[StyleSheet.absoluteFill, { overflow: 'hidden' }]}>
      {Array.from({ length: count }, (_, key) => <Panel key={key} tab={key} {...{ x, at, to, y, start, pin }}>{panel(key, rows)}</Panel>)}
    </View>
  );
  /** Of the tabs in the list's header; `bar` covers its top. */
  const measure = useCallback((layout: { y: number; height: number }, bar: number) => {
    start.value = layout.y + layout.height;
    pin.value = Math.max(0, layout.y - bar);
  }, [start, pin]);
  /** Goes below `length` rows, so that they can stand under the bar. */
  const filler = (length: number) => <View style={{ height: pinned ? Math.max(0, height - length * ROW) : 0 }} />;
  return { row, around, tap, selected, panels, measure, filler };
}

function Panel({ tab, x, at, to, y, start, pin, children }: Pick<Tabs, 'x' | 'at' | 'to'> & { tab: number; y: SharedValue<number>; start: SharedValue<number>; pin: SharedValue<number>; children: ReactNode }) {
  const { width } = useWindowDimensions();
  const place = useAnimatedStyle(() => {
    const beside = tab === to.value && tab !== at.value;
    // Out of sight it does not follow the scrolling.
    if (!beside) return { opacity: 0, transform: [{ translateX: width }, { translateY: 0 }] };
    return { opacity: 1, transform: [{ translateX: Math.sign(tab - at.value) * width + x.value }, { translateY: start.value - Math.min(y.value, pin.value) }] };
  });
  return <Animated.View style={[{ position: 'absolute', left: 0, right: 0, top: 0 }, place]}>{children}</Animated.View>;
}
