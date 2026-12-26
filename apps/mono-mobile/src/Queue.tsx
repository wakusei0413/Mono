import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { FlatList, Pressable, StyleSheet, Text, useWindowDimensions, type StyleProp, type ViewStyle } from 'react-native';
import { GestureDetector, usePanGesture } from 'react-native-gesture-handler';
import Animated, { useAnimatedStyle, useSharedValue, withSpring, withTiming, type SharedValue } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { call, useCore, type Track } from './core';
import { nav } from './nav';
import { Sheet, useClose, useSheetList } from './Sheet';
import { t } from './text';
import { useTheme } from './theme';
import { tuning } from './tuning';
import { Icon, IconButton } from './widgets';

const ROW = 56;

/** The row that is dragged, where it would land, and how far it was moved. */
type Drag = { from: SharedValue<number>; to: SharedValue<number>; y: SharedValue<number>; count: SharedValue<number>; drop: (from: number, to: number) => void };
const DragContext = createContext<Drag | null>(null);

export const showQueue = () => nav.present((closed) => <Queue closed={closed} />);

function Queue({ closed }: { closed: () => void }) {
  const { height } = useWindowDimensions();
  const count = useCore('queue', (queue) => queue?.tracks.length ?? 0);
  return <Sheet title={t('queue_count', count)} height={height * 0.72} onClosed={closed} action={<Clear />}><Songs /></Sheet>;
}

function Clear() {
  const theme = useTheme();
  const close = useClose();
  return (
    <IconButton
      name="trash" label={t('clear_queue')} color={theme.muted}
      onPress={() => {
        call('clearQueue');
        nav.tell(t('queue_cleared'), () => call('undoClearQueue'));
        close();
      }}
    />
  );
}

function Songs() {
  const insets = useSafeAreaInsets();
  const queue = useCore('queue') ?? { tracks: [], index: 0 };
  // After a drop the new order shows at once; the core answers a moment later.
  const [moved, setMoved] = useState<{ of: Track[]; tracks: Track[]; index: number } | null>(null);
  const { tracks, index } = moved?.of === queue.tracks ? moved : queue;
  const from = useSharedValue(-1);
  const to = useSharedValue(-1);
  const y = useSharedValue(0);
  const count = useSharedValue(tracks.length);
  useEffect(() => { count.value = tracks.length; }, [count, tracks.length]);
  // Rows go back to their places in the same frame in which the list has the new order.
  useEffect(() => { from.value = -1; to.value = -1; y.value = 0; }, [tracks, from, to, y]);
  const latest = useRef({ queue, tracks, index });
  useEffect(() => { latest.current = { queue, tracks, index }; });
  const drag = useMemo((): Drag => ({
    from, to, y, count,
    drop: (a, b) => {
      const { queue, tracks, index } = latest.current;
      const next = [...tracks];
      next.splice(b, 0, ...next.splice(a, 1));
      setMoved({ of: queue.tracks, tracks: next, index: index === a ? b : a < index && index <= b ? index - 1 : b <= index && index < a ? index + 1 : index });
      call('moveInQueue', a, b);
    },
  }), [from, to, y, count]);
  const { gesture, onScroll } = useSheetList();
  return (
    <DragContext.Provider value={drag}>
      <GestureDetector gesture={gesture}>
        <FlatList
          data={tracks} style={{ flex: 1 }} onScroll={onScroll} scrollEventThrottle={16} overScrollMode="never"
          keyExtractor={(track, at) => `${at}:${track.provider}:${track.id}`}
          getItemLayout={(_, at) => ({ length: ROW, offset: ROW * at, index: at })}
          initialScrollIndex={Math.max(0, Math.min(index, tracks.length - 1) - 2)}
          contentContainerStyle={{ paddingBottom: insets.bottom + 12 }} CellRendererComponent={Cell}
          renderItem={({ item, index: at }) => <Row track={item} at={at} current={at === index} />}
        />
      </GestureDetector>
    </DragContext.Provider>
  );
}

/** Moves out of the way of the dragged row, which floats above the others. */
function Cell({ index, children, style, ...rest }: { index: number; children?: ReactNode; style?: StyleProp<ViewStyle> }) {
  const { from, to, y } = useContext(DragContext)!;
  const place = useAnimatedStyle(() => {
    const a = from.value;
    const b = to.value;
    if (a < 0) return { zIndex: 0, transform: [{ translateY: 0 }] };
    if (index === a) return { zIndex: 1, transform: [{ translateY: y.value }] };
    const shift = a < index && index <= b ? -ROW : b <= index && index < a ? ROW : 0;
    return { zIndex: 0, transform: [{ translateY: withSpring(shift, tuning.snap) }] };
  });
  return <Animated.View {...rest} style={[style, place]}>{children}</Animated.View>;
}

function Row({ track, at, current }: { track: Track; at: number; current: boolean }) {
  const theme = useTheme();
  const { from, to, y, count, drop } = useContext(DragContext)!;
  const pan = usePanGesture({
    activeOffsetY: [-4, 4],
    onActivate: () => { 'worklet'; from.value = at; to.value = at; y.value = 0; },
    onUpdate: (e) => {
      'worklet';
      y.value = e.translationY;
      to.value = Math.min(count.value - 1, Math.max(0, at + Math.round(e.translationY / ROW)));
    },
    onDeactivate: () => {
      'worklet';
      const target = to.value;
      y.value = withTiming((target - at) * ROW, { duration: 120 }, () => {
        if (target === at) from.value = -1;
        else scheduleOnRN(drop, at, target);
      });
    },
  });
  const lifted = useAnimatedStyle(() => ({ opacity: withTiming(from.value === at ? 1 : 0, { duration: 120 }) }));
  return (
    <Pressable style={styles.row} android_ripple={{ color: `${theme.foreground}1f` }} onPress={() => call('playQueueIndex', at)}>
      <Animated.View style={[styles.lifted, { backgroundColor: theme.surface }, lifted]} />
      <GestureDetector gesture={pan}>
        <Animated.View accessibilityLabel={t('reorder')} style={styles.grip}><Icon name="grip" size={18} color={theme.muted} /></Animated.View>
      </GestureDetector>
      <Animated.View style={{ flex: 1, paddingLeft: 4 }}>
        <Text numberOfLines={1} style={{ fontSize: 15, lineHeight: 20, color: current ? theme.accent : theme.foreground, fontWeight: current ? '600' : '400' }}>{track.name}</Text>
        <Text numberOfLines={1} style={{ fontSize: 12, lineHeight: 17, color: theme.muted }}>{track.artists}</Text>
      </Animated.View>
      <IconButton name="close" label={t('remove')} onPress={() => call('removeFromQueue', at)} size={44} icon={16} color={theme.muted} />
    </Pressable>
  );
}

const styles = StyleSheet.create({
  row: { height: ROW, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 12 },
  lifted: { position: 'absolute', left: 8, right: 8, top: 0, bottom: 0, borderRadius: 16 },
  grip: { width: 44, height: 44, alignItems: 'center', justifyContent: 'center' },
});
