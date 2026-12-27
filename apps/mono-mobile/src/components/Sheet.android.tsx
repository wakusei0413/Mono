import { createContext, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from 'react';
import { Pressable, StyleSheet, Text, useWindowDimensions, View, type StyleProp, type ViewStyle } from 'react-native';
import { GestureDetector, useNativeGesture, usePanGesture, type NativeGesture, type PanGesture } from 'react-native-gesture-handler';
import Animated, { cancelAnimation, useAnimatedScrollHandler, useAnimatedStyle, useSharedValue, withSpring, type SharedValue } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { t } from '../i18n';
import { NativeDialog, NativeMenu, NativeOptions } from '../native/material';
import { Level, useBack } from '../store/backManager';
import { nav } from '../store/navStore';
import { useTheme } from '../theme';
import { spring, tuning } from '../tuning';
import { endOf, under } from '../utils/fluid';
import { svgOf, type OwnIcon } from './Icon';
import { IconButton } from './Primitives';

type Inside = { close: () => void; pan: PanGesture; scroll: NativeGesture; top: SharedValue<number> };
const SheetContext = createContext<Inside | null>(null);

/** Slides the sheet away that this is in. */
export const useClose = () => useContext(SheetContext)!.close;

/** What a control in a sheet has to keep its touches from. */
export function useSheetGestures() {
  const { pan, scroll } = useContext(SheetContext)!;
  return useMemo(() => [pan, scroll], [pan, scroll]);
}

/** A sheet from below. It follows a finger that pulls it down, also from a list that is at its top. */
export function Sheet({
  title,
  onBack,
  action,
  height,
  onClosed,
  children,
}: {
  title?: string;
  onBack?: () => void;
  action?: ReactNode;
  /** Of a sheet with a list; others are as high as what they hold. */
  height?: number;
  onClosed: () => void;
  children: ReactNode;
}) {
  const theme = useTheme();
  const window = useWindowDimensions();
  const insets = useSafeAreaInsets();
  /** How much of the sheet is out: 0 to 1. */
  const shown = useSharedValue(0);
  const tall = useSharedValue(height ?? 0);
  const top = useSharedValue(0);
  const pulled = useSharedValue(0);
  const closing = useSharedValue(false);
  /** Stopped on its way by a finger that has not moved it yet. */
  const caught = useSharedValue(false);
  const opened = useRef(false);
  const finishedRef = useRef(false);

  const finishClose = useCallback(() => {
    if (finishedRef.current) return;
    finishedRef.current = true;
    onClosed();
  }, [onClosed]);

  const settle = useCallback(
    (to: number, velocity = 0) => {
      'worklet';
      closing.set(to === 0);
      shown.set(
        withSpring(to, spring(velocity), (finished) => {
          if (finished && to === 0) scheduleOnRN(finishClose);
        }),
      );
    },
    [closing, shown, finishClose],
  );

  const close = useCallback(() => {
    if (closing.get()) return;
    if (tall.get() <= 0) {
      finishClose();
      return;
    }
    settle(0);
  }, [closing, tall, finishClose, settle]);

  useBack(Level.Layer, true, close);

  const scroll = useNativeGesture();
  const pan = usePanGesture({
    // Upwards as well: one that is leaving can be caught and pushed back.
    activeOffsetY: [-8, 8],
    failOffsetX: [-24, 24],
    simultaneousWith: scroll,
    onBegin: () => {
      'worklet';
      if (tall.get() <= 0 || !under(shown.get())) return;
      cancelAnimation(shown);
      caught.set(true);
    },
    onActivate: () => {
      'worklet';
      // From where it is, also in the middle of its way.
      const out = shown.get();
      if (closing.get() && !under(out)) return;
      caught.set(false);
      pulled.set(Math.max(0, (1 - out) * tall.get()));
      if (closing.get()) closing.set(false);
      cancelAnimation(shown);
    },
    onUpdate: (e) => {
      'worklet';
      if (closing.get()) return;
      if (top.get() > 0 && pulled.get() === 0) return;
      const nextPulled = Math.max(0, pulled.get() + e.changeY);
      pulled.set(nextPulled);
      if (tall.get() > 0) shown.set(1 - Math.min(1, nextPulled / tall.get()));
    },
    onDeactivate: (e) => {
      'worklet';
      if (closing.get() || pulled.get() === 0) {
        pulled.set(0);
        return;
      }
      const h = tall.get();
      pulled.set(0);
      if (h <= 0) return;
      const velocity = -e.velocityY / h;
      settle(endOf(shown.get(), velocity, tuning.flick / h), velocity);
    },
    onFinalize: () => {
      'worklet';
      if (caught.get()) {
        caught.set(false);
        settle(closing.get() ? 0 : 1);
        return;
      }
      if (closing.get() || pulled.get() === 0) return;
      // Taken away from the finger.
      pulled.set(0);
      settle(1);
    },
  });

  const scrim = useAnimatedStyle(() => ({ opacity: shown.get() * 0.5 }));
  const slide = useAnimatedStyle(() => ({
    opacity: tall.get() > 0 ? 1 : 0,
    transform: [{ translateY: (1 - shown.get()) * tall.get() }],
  }));

  const ctx = useMemo<Inside>(() => ({ close, pan, scroll, top }), [close, pan, scroll, top]);

  return (
    <SheetContext.Provider value={ctx}>
      <Animated.View style={[StyleSheet.absoluteFill, { backgroundColor: '#000' }, scrim]}>
        <Pressable style={StyleSheet.absoluteFill} onPress={close} />
      </Animated.View>
      <GestureDetector gesture={pan}>
        <Animated.View
          style={[styles.sheet, { height, maxHeight: window.height - insets.top - 24, backgroundColor: theme.elevated }, slide]}
          onLayout={(e) => {
            tall.set(e.nativeEvent.layout.height);
            if (opened.current) return;
            opened.current = true;
            settle(1);
          }}
        >
          <View style={[styles.grip, { backgroundColor: theme.muted }]} />
          {title !== undefined && (
            <View style={styles.head}>
              {onBack && <IconButton name="arrow_left" label={t('back')} onPress={onBack} icon={21} style={{ marginLeft: -14 }} />}
              <Text numberOfLines={1} style={{ flex: 1, color: theme.foreground, fontSize: 17, fontWeight: '600' }}>
                {title}
              </Text>
              {action}
            </View>
          )}
          {children}
        </Animated.View>
      </GestureDetector>
    </SheetContext.Provider>
  );
}

/** What a sheet holds when it may not fit. */
export function SheetScroll({ children, gap = 10 }: { children: ReactNode; gap?: number }) {
  const insets = useSafeAreaInsets();
  const { scroll, top } = useContext(SheetContext)!;
  const onScroll = useAnimatedScrollHandler((e) => {
    top.set(e.contentOffset.y);
  });
  return (
    <GestureDetector gesture={scroll}>
      <Animated.ScrollView
        onScroll={onScroll}
        scrollEventThrottle={16}
        overScrollMode="never"
        keyboardShouldPersistTaps="handled"
        style={{ flexGrow: 0 }}
        contentContainerStyle={{ gap, paddingBottom: insets.bottom + 12 }}
      >
        {children}
      </Animated.ScrollView>
    </GestureDetector>
  );
}

/** For the lists of a sheet: exposes the native scroll gesture and shared scroll offset for pull-to-dismiss. */
export function useSheetList() {
  const { scroll, top } = useContext(SheetContext)!;
  return { gesture: scroll, top };
}

export type Option<T> = { key: T; label: string; detail?: string };

/** Asks for one of several. */
export function choose<T>(title: string, options: Option<T>[], selected: T | undefined, onChoose: (key: T) => void) {
  nav.present((closed) => <Options title={title} options={options} selected={selected} onChoose={onChoose} closed={closed} />);
}

function Options<T>({
  title,
  options,
  selected,
  onChoose,
  closed,
}: {
  title: string;
  options: Option<T>[];
  selected: T | undefined;
  onChoose: (key: T) => void;
  closed: () => void;
}) {
  const theme = useTheme();
  return (
    <NativeOptions
      pointerEvents="none"
      style={StyleSheet.absoluteFill}
      dark={theme.dark}
      title={title}
      options={options.map(({ label, detail }) => ({ label, detail }))}
      selected={options.findIndex(({ key }) => key === selected)}
      check={svgOf('check')}
      onPick={({ nativeEvent: { at } }) => {
        const option = options[at];
        if (option) onChoose(option.key);
      }}
      onClosed={closed}
    />
  );
}

/** Asks before what cannot be taken back; `action` names it on the button. */
export function confirm({
  title,
  detail,
  action,
  harmless,
  run,
}: {
  title: string;
  detail: string;
  action: string;
  /** Nothing is lost by it, so its button doesn't warn. */
  harmless?: boolean;
  run: () => void;
}) {
  nav.present((closed) => <Dialog title={title} detail={detail} action={action} harmless={harmless} run={run} closed={closed} />);
}

/** Asks for a text. */
export function ask({
  title,
  label,
  action,
  initial,
  lines,
  run,
}: {
  title: string;
  label: string;
  action: string;
  initial?: string;
  /** Of a longer text. */
  lines?: number;
  run: (text: string) => void;
}) {
  nav.present((closed) => <Dialog title={title} label={label} action={action} initial={initial} lines={lines} run={run} closed={closed} />);
}

function Dialog({
  run,
  closed,
  initial,
  lines,
  ...rest
}: {
  title: string;
  detail?: string;
  label?: string;
  action: string;
  harmless?: boolean;
  initial?: string;
  lines?: number;
  run: (text: string) => void;
  closed: () => void;
}) {
  const theme = useTheme();
  return (
    <NativeDialog
      pointerEvents="none"
      style={StyleSheet.absoluteFill}
      dark={theme.dark}
      cancel={t('cancel')}
      initial={initial ?? ''}
      lines={lines ?? 1}
      {...rest}
      onAnswer={({ nativeEvent: { text } }) => {
        closed();
        if (text !== null) run(text);
      }}
    />
  );
}

export type MenuItem = { icon: OwnIcon; text: string; destructive?: boolean; run: () => void };

/** A small menu that hangs from what opens it; its groups are set apart by a gap. */
export function Menu({
  groups,
  title,
  style,
  children,
}: {
  groups: MenuItem[][];
  title?: string;
  style?: StyleProp<ViewStyle>;
  children: (open: () => void) => ReactNode;
}) {
  const theme = useTheme();
  // As they were when it was opened: picking one must not run another that took its place.
  const [shown, setShown] = useState<MenuItem[][] | null>(null);
  return (
    <View style={style}>
      {children(() => setShown(groups.filter((group) => group.length)))}
      {shown && (
        <NativeMenu
          pointerEvents="none"
          style={StyleSheet.absoluteFill}
          dark={theme.dark}
          title={title}
          groups={shown.map((items) => items.map(({ icon, text, destructive }) => ({ icon: svgOf(icon), text, destructive: !!destructive })))}
          onPick={({ nativeEvent: { group, at } }) => {
            shown[group]?.[at]?.run();
          }}
          onClosed={() => setShown(null)}
        />
      )}
    </View>
  );
}

const styles = StyleSheet.create({
  sheet: { position: 'absolute', left: 0, right: 0, bottom: 0, borderTopLeftRadius: 28, borderTopRightRadius: 28, overflow: 'hidden' },
  grip: { width: 32, height: 4, borderRadius: 2, opacity: 0.4, alignSelf: 'center', marginTop: 12, marginBottom: 12 },
  head: { flexDirection: 'row', alignItems: 'center', minHeight: 44, paddingLeft: 20, paddingRight: 8, marginBottom: 6 },
});
