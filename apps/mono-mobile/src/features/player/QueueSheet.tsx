import { createContext, forwardRef, memo, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  FlatList,
  Pressable,
  StyleSheet,
  Text,
  useWindowDimensions,
  View,
  type LayoutChangeEvent,
  type ScrollViewInstance,
  type ScrollViewProps,
  type StyleProp,
  type ViewStyle,
} from 'react-native';
import { GestureDetector, usePanGesture, useSimultaneousGestures } from 'react-native-gesture-handler';
import Animated, {
  scrollTo,
  useAnimatedRef,
  useAnimatedStyle,
  useFrameCallback,
  useScrollOffset,
  useSharedValue,
  withSpring,
  withTiming,
  type SharedValue,
} from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { EmptyState, Icon, IconButton } from '../../components/Primitives';
import { Sheet, useClose, useSheetGestures, useSheetList } from '../../components/Sheet';
import { useOwnTouch } from '../../hooks/useOwnTouch';
import { t } from '../../i18n';
import { core, useCoreStore } from '../../store/coreStore';
import { feel } from '../../native/haptics';
import { nav } from '../../store/navStore';
import { LIFT, useTheme } from '../../theme';
import type { Track } from '../../types/core';
import { swift, tuning } from '../../tuning';
import { soft } from '../../utils/fluid';

const ROW = 56;
const EDGE_ZONE = 64;
const AUTO_SCROLL_SPEED = 0.45; // px/ms

type QueueEntry = { uid: string; track: Track };

/** Assigns stable synthetic occurrence IDs so duplicate tracks in a queue never collide. */
function buildQueueEntries(tracks: Track[]): QueueEntry[] {
  const seen = new Map<string, number>();
  return tracks.map((track) => {
    const base = `${track.provider}:${track.id}`;
    const occ = seen.get(base) ?? 0;
    seen.set(base, occ + 1);
    return { uid: `${base}#${occ}`, track };
  });
}

type Drag = {
  from: SharedValue<number>;
  to: SharedValue<number>;
  y: SharedValue<number>;
  count: SharedValue<number>;
  dragEdge: SharedValue<-1 | 0 | 1>;
  listScrollY: SharedValue<number>;
  listHeight: SharedValue<number>;
  setAutoScroll: (active: boolean) => void;
  drop: (from: number, to: number) => void;
};
const DragContext = createContext<Drag | null>(null);

type Queue = { tracks: Track[]; index: number };
const NO_QUEUE: Queue = { tracks: [], index: 0 };

export const showQueue = () => nav.present((closed) => <QueueSheet closed={closed} />);

function QueueSheet({ closed }: { closed: () => void }) {
  const { height } = useWindowDimensions();
  const count = useCoreStore((s) => s.queue?.tracks.length ?? 0);
  return (
    <Sheet title={t('queue_count', count)} height={height * 0.72} onClosed={closed} action={<ClearQueueButton />}>
      <QueueList />
    </Sheet>
  );
}

function ClearQueueButton() {
  const muted = useTheme().muted;
  const close = useClose();
  return (
    <IconButton
      name="trash"
      label={t('clear_queue')}
      color={muted}
      onPress={() => {
        core.clearQueue();
        nav.tell(t('queue_cleared'), () => core.undoClearQueue());
        close();
      }}
    />
  );
}

export function QueueList() {
  const insets = useSafeAreaInsets();
  const queue = useCoreStore((s) => s.queue) ?? NO_QUEUE;
  // After a drop the new order shows at once; the core answers a moment later.
  const [moved, setMoved] = useState<(Queue & { of: Queue }) | null>(null);
  const { tracks, index } = moved?.of === queue ? moved : queue;
  const entries = useMemo(() => buildQueueEntries(tracks), [tracks]);

  const { gesture, top } = useSheetList();
  const scrollRef = useAnimatedRef<Animated.ScrollView>();
  useScrollOffset(scrollRef, top);
  const from = useSharedValue(-1);
  const to = useSharedValue(-1);
  const y = useSharedValue(0);
  const count = useSharedValue(tracks.length);
  const dragEdge = useSharedValue<-1 | 0 | 1>(0);
  const listHeight = useSharedValue(0);
  const initializedRef = useRef(false);

  const renderScrollComponent = useMemo(() => {
    const QueueScrollView = forwardRef<ScrollViewInstance, ScrollViewProps>(function QueueScrollView(props, ref) {
      const setRef = useCallback(
        (node: ScrollViewInstance | null) => {
          scrollRef(node as never);
          if (typeof ref === 'function') ref(node);
          else if (ref) ref.current = node;
        },
        [ref],
      );
      return <Animated.ScrollView {...props} ref={setRef as never} />;
    });
    const renderScroll = (props: ScrollViewProps) => <QueueScrollView {...props} />;
    return renderScroll;
  }, [scrollRef]);

  useEffect(() => {
    count.set(tracks.length);
  }, [count, tracks.length]);

  // Rows go back to their places in the same frame in which the list has the new order.
  useEffect(() => {
    from.set(-1);
    to.set(-1);
    y.set(0);
    dragEdge.set(0);
  }, [tracks, from, to, y, dragEdge]);

  // Auto-scroll smoothly only while dragging a row near the top or bottom edge of the queue.
  const autoScroll = useFrameCallback((frame) => {
    'worklet';
    const dir = dragEdge.get();
    if (dir === 0 || from.get() < 0) return;
    const dt = frame.timeSincePreviousFrame ?? 16;
    const maxOffset = Math.max(0, count.get() * ROW - listHeight.get());
    const nextOffset = Math.min(maxOffset, Math.max(0, top.get() + dir * AUTO_SCROLL_SPEED * dt));
    if (nextOffset !== top.get()) {
      const delta = nextOffset - top.get();
      top.set(nextOffset);
      const nextY = y.get() + delta;
      y.set(nextY);
      const place = Math.min(count.get() - 1, Math.max(0, from.get() + Math.round(nextY / ROW)));
      if (place !== to.get()) {
        to.set(place);
        scheduleOnRN(feel, 'tick');
      }
      scrollTo(scrollRef, 0, nextOffset, false);
    }
  }, false);

  useEffect(() => () => autoScroll.setActive(false), [autoScroll]);
  const setAutoScroll = useCallback((active: boolean) => autoScroll.setActive(active), [autoScroll]);

  const latest = useRef({ queue, tracks, index });
  useEffect(() => {
    latest.current = { queue, tracks, index };
  });

  const drag = useMemo<Drag>(
    () => ({
      from,
      to,
      y,
      count,
      dragEdge,
      listScrollY: top,
      listHeight,
      setAutoScroll,
      drop: (a, b) => {
        const current = latest.current;
        const next = [...current.tracks];
        const [item] = next.splice(a, 1);
        if (!item) return;
        next.splice(b, 0, item);
        const nextIndex =
          current.index === a
            ? b
            : a < current.index && current.index <= b
              ? current.index - 1
              : b <= current.index && current.index < a
                ? current.index + 1
                : current.index;
        setMoved({ of: current.queue, tracks: next, index: nextIndex });
        core.moveInQueue(a, b);
      },
    }),
    [from, to, y, count, dragEdge, top, listHeight, setAutoScroll],
  );

  const initialScrollIndex = entries.length > 0 ? Math.max(0, Math.min(index, entries.length - 1) - 2) : undefined;
  const handleLayout = useCallback(
    (e: LayoutChangeEvent) => {
      const h = e.nativeEvent.layout.height;
      listHeight.set(h);
      if (!initializedRef.current && h > 0) {
        initializedRef.current = true;
        const maxOffset = Math.max(0, entries.length * ROW - h);
        const initialOffset = Math.min(maxOffset, (initialScrollIndex ?? 0) * ROW);
        if (initialOffset > 0 && top.get() === 0) {
          top.set(initialOffset);
        }
      }
    },
    [entries.length, initialScrollIndex, listHeight, top],
  );

  const renderItem = useCallback(
    ({ item, index: at }: { item: QueueEntry; index: number }) => <QueueRow track={item.track} at={at} current={at === index} />,
    [index],
  );

  const keyExtractor = useCallback((entry: QueueEntry) => entry.uid, []);
  const getItemLayout = useCallback((_: ArrayLike<QueueEntry> | null | undefined, at: number) => ({ length: ROW, offset: ROW * at, index: at }), []);
  const contentContainerStyle = useMemo(() => ({ paddingBottom: insets.bottom + 12 }), [insets.bottom]);

  if (entries.length === 0) {
    return (
      <View style={styles.empty}>
        <EmptyState icon="list_music" title={t('queue_empty')} />
      </View>
    );
  }

  return (
    <DragContext.Provider value={drag}>
      <GestureDetector gesture={gesture}>
        <FlatList
          data={entries}
          style={styles.list}
          renderScrollComponent={renderScrollComponent}
          onLayout={handleLayout}
          overScrollMode="never"
          initialNumToRender={14}
          maxToRenderPerBatch={8}
          windowSize={5}
          updateCellsBatchingPeriod={30}
          removeClippedSubviews
          keyExtractor={keyExtractor}
          getItemLayout={getItemLayout}
          initialScrollIndex={initialScrollIndex}
          contentContainerStyle={contentContainerStyle}
          CellRendererComponent={QueueCell}
          renderItem={renderItem}
        />
      </GestureDetector>
    </DragContext.Provider>
  );
}

/** Moves out of the way of the dragged row, which floats above the others. */
function QueueCell({ index, children, style, ...rest }: { index: number; children?: ReactNode; style?: StyleProp<ViewStyle> }) {
  const { from, to, y } = useContext(DragContext)!;
  const wasShifted = useSharedValue(false);
  const place = useAnimatedStyle(() => {
    const a = from.get();
    const b = to.get();
    if (a < 0) {
      if (wasShifted.get()) wasShifted.set(false);
      return { zIndex: 0, transform: [{ translateY: 0 }] };
    }
    if (index === a) {
      wasShifted.set(true);
      return { zIndex: 1, transform: [{ translateY: y.get() }] };
    }
    const shift = a < index && index <= b ? -ROW : b <= index && index < a ? ROW : 0;
    if (shift === 0 && !wasShifted.get()) {
      return { zIndex: 0, transform: [{ translateY: 0 }] };
    }
    wasShifted.set(shift !== 0);
    return { zIndex: 0, transform: [{ translateY: withSpring(shift, tuning.snap) }] };
  });
  return (
    <Animated.View {...rest} style={[style, place]}>
      {children}
    </Animated.View>
  );
}

const QueueRow = memo(function QueueRow({ track, at, current }: { track: Track; at: number; current: boolean }) {
  const theme = useTheme();
  const sheetGestures = useSheetGestures();
  const ownTouch = useOwnTouch(sheetGestures);
  const { from, to, y, count, dragEdge, listScrollY, listHeight, setAutoScroll, drop } = useContext(DragContext)!;
  const dragStartScrollY = useSharedValue(0);

  const pan = usePanGesture({
    activeOffsetY: [-4, 4],
    onActivate: () => {
      'worklet';
      from.set(at);
      to.set(at);
      y.set(0);
      dragStartScrollY.set(listScrollY.get());
      dragEdge.set(0);
      scheduleOnRN(setAutoScroll, true);
      scheduleOnRN(feel, 'lift');
    },
    onUpdate: (e) => {
      'worklet';
      const scrollDelta = listScrollY.get() - dragStartScrollY.get();
      const offsetY = e.translationY + scrollDelta;
      // Past the first and the last place it only gives a little.
      y.set(soft(offsetY, -at * ROW, (count.get() - 1 - at) * ROW, ROW));
      const place = Math.min(count.get() - 1, Math.max(0, at + Math.round(offsetY / ROW)));
      if (place !== to.get()) {
        to.set(place);
        scheduleOnRN(feel, 'tick');
      }
      const rowScreenY = at * ROW + offsetY - listScrollY.get();
      if (rowScreenY < EDGE_ZONE) dragEdge.set(-1);
      else if (rowScreenY + ROW > listHeight.get() - EDGE_ZONE) dragEdge.set(1);
      else dragEdge.set(0);
    },
    onDeactivate: (e) => {
      'worklet';
      dragEdge.set(0);
      scheduleOnRN(setAutoScroll, false);
      if (from.get() !== at) return;
      const target = to.get();
      scheduleOnRN(feel, 'drop');
      // Row lives inside scrolling content, so slot `target` is always `(target - at) * ROW`.
      y.set(
        withSpring((target - at) * ROW, swift(e.velocityY), () => {
          if (target === at) {
            from.set(-1);
            to.set(-1);
            y.set(0);
          } else {
            scheduleOnRN(drop, at, target);
          }
        }),
      );
    },
    onFinalize: () => {
      'worklet';
      dragEdge.set(0);
      scheduleOnRN(setAutoScroll, false);
    },
  });

  const handlePlay = useCallback(() => core.playQueueIndex(at), [at]);
  const handleRemove = useCallback(() => core.removeFromQueue(at), [at]);
  const gripGesture = useSimultaneousGestures(ownTouch, pan);
  const lifted = useAnimatedStyle(() => ({ opacity: withTiming(from.get() === at ? 1 : 0, { duration: 120 }) }));
  return (
    <Pressable style={styles.row} android_ripple={theme.ripple} onPress={handlePlay}>
      {current && <View pointerEvents="none" style={[styles.playingBg, { backgroundColor: theme.playingBg }]} />}
      <Animated.View style={[styles.lifted, { backgroundColor: theme.surface, boxShadow: LIFT }, lifted]} />
      <GestureDetector gesture={gripGesture}>
        <Animated.View accessibilityLabel={t('reorder')} style={styles.grip}>
          <Icon name="grip" size={18} color={theme.muted} />
        </Animated.View>
      </GestureDetector>
      <View style={styles.body}>
        <View style={styles.titleRow}>
          {current && <Icon name="audio_lines" size={13} color={theme.accent} />}
          <Text
            numberOfLines={1}
            style={[styles.title, { color: current ? theme.accent : theme.foreground, fontWeight: current ? '600' : '400' }]}
          >
            {track.name}
          </Text>
        </View>
        <Text numberOfLines={1} style={[styles.subtitle, { color: theme.muted }]}>
          {track.artists}
        </Text>
      </View>
      <Pressable
        onPress={handleRemove}
        accessibilityRole="button"
        accessibilityLabel={t('remove')}
        android_ripple={theme.rippleBorderless}
        style={styles.remove}
      >
        <Icon name="close" size={16} color={theme.muted} />
      </Pressable>
    </Pressable>
  );
});

const styles = StyleSheet.create({
  list: { flex: 1 },
  empty: { flex: 1, justifyContent: 'center' },
  row: { height: ROW, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 12 },
  playingBg: { position: 'absolute', left: 8, right: 8, top: 2, bottom: 2, borderRadius: 14 },
  lifted: { position: 'absolute', left: 8, right: 8, top: 0, bottom: 0, borderRadius: 16 },
  grip: { width: 44, height: 44, alignItems: 'center', justifyContent: 'center' },
  body: { flex: 1, paddingLeft: 4 },
  titleRow: { flexDirection: 'row', alignItems: 'center', gap: 5 },
  title: { flexShrink: 1, fontSize: 15, lineHeight: 20 },
  subtitle: { fontSize: 12, lineHeight: 17 },
  remove: { width: 44, height: 44, alignItems: 'center', justifyContent: 'center' },
});
