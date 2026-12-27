import { forwardRef, useCallback, useContext, useMemo, useRef, type ReactNode } from 'react';
import {
  StyleSheet,
  useWindowDimensions,
  View,
  type ScrollViewInstance,
  type ScrollViewProps,
} from 'react-native';
import Animated, {
  Extrapolation,
  interpolate,
  useAnimatedRef,
  useAnimatedStyle,
  useScrollOffset,
  useSharedValue,
  type SharedValue,
} from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { t } from '../i18n';
import { Front } from '../hooks/useFront';
import { nav } from '../store/navStore';
import { useTheme } from '../theme';
import { Actions } from './controls';
import { Floating } from './Floating';
import { navOnTop } from './navPlace';

/** Height of the bar below the status bar. */
export const BAR = 64;
/** How far below the bar the content has faded back in. */
const FADE = 20;
/** Height of what floats around a title in the bar. */
const CAPSULE = 44;
/** Height of a large title's row. */
const LARGE = 56;
/** Size of a title in the bar. */
const SIZE = 19;
/** Room of the back button and of two buttons on the right, gaps included. */
const BEFORE = 76;
const AFTER = 126;
/** Width of the tabs where they stand in the middle of this bar. */
export const TABS_WIDTH = 380;
/** Extra room above a large title beside a back button, so that it can step aside before it passes it. */
const ASIDE = 40;

/** Where a title rests in its page; `top` counts from below the status bar. */
type Rest = { left: number; top: number; width?: number; size: number; line: number };
/** Where the title rests that is not in the middle of its page. */
export type TitlePlace = { left: number; size: number; line: number };

/**
 * There is no bar: buttons and the title float over the content, which fades out towards the edge of
 * the screen like over the edge of a curved one. Buttons stand in circles of their own. A page with a title has one of it, which travels from its place
 * in the page into the bar with the finger, on the UI thread: never a second one that takes over.
 * - `large`: the title a page starts with;
 * - `under`: the title that far below the bar, centered or in its `place`, and the bar is clear until that has gone.
 */
export function TopBar({
  title,
  back = true,
  onBack = nav.back,
  y,
  large,
  leading,
  under,
  place,
  margin = 0,
  width: textWidth = 0,
  children,
}: {
  title: string;
  /** A tab's own screen has nowhere to go back to. */
  back?: boolean;
  onBack?: () => void;
  /** How far the page is scrolled. */
  y?: SharedValue<number>;
  large?: boolean;
  /** Before the large title, and it goes along. */
  leading?: ReactNode;
  under?: number;
  place?: TitlePlace;
  /** What stays free beside the page. */
  margin?: number;
  /** Of the text of an `under` title, as the page measured it. */
  width?: number;
  children?: ReactNode;
}) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const screen = useWindowDimensions().width;
  const still = useSharedValue(0);
  const scrolled = y ?? still;

  const ground = useAnimatedStyle(() => ({
    opacity: under === undefined ? 1 : interpolate(scrolled.get(), [under - BAR, under], [0, 1], Extrapolation.CLAMP),
  }));

  // With the tabs in the middle, a title has only what is left of them.
  const tabs = navOnTop(screen);
  const room = tabs ? (screen - TABS_WIDTH) / 2 - BEFORE : screen - BEFORE - AFTER;

  const rest: Rest | null = large
    ? { left: 20 + margin, top: BAR + 2 + (back ? ASIDE : 0), size: 32, line: 40 }
    : under !== undefined && textWidth > 0
      ? { left: (screen - textWidth) / 2, size: 21, line: 27, ...place, top: BAR + under, width: textWidth + 2 }
      : null;

  // Fallback header title before `under` text measurement arrives so users never see an empty bar when scrolled.
  const showFallback = under !== undefined && textWidth <= 0 && title.length > 0;
  const fallbackStyle = useAnimatedStyle(() => ({
    opacity: under === undefined ? 1 : interpolate(scrolled.get(), [under - BAR, under], [0, 1], Extrapolation.CLAMP),
  }));

  return (
    <View pointerEvents="box-none">
      <Animated.View
        pointerEvents="none"
        style={[
          styles.fade,
          {
            height: top + BAR + FADE,
            experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet} 0%, ${theme.sheet}e6 35%, ${theme.sheet}99 65%, ${theme.sheet}00 100%)`,
          },
          ground,
        ]}
      />
      {/* A finger beside the buttons scrolls what is below. */}
      <View pointerEvents="box-none" style={[styles.row, { marginTop: top }]}>
        {back && <Actions items={[{ icon: 'arrow_left', label: t('back') }]} onPress={onBack} />}
        <View pointerEvents="none" style={[{ flex: 1 }, tabs && { maxWidth: room }]}>
          {!large && under === undefined && (
            <Animated.Text numberOfLines={1} style={[styles.title, { color: theme.foreground }]}>
              {title}
            </Animated.Text>
          )}
          {showFallback && (
            <Animated.Text numberOfLines={1} style={[styles.title, { color: theme.foreground }, fallbackStyle]}>
              {title}
            </Animated.Text>
          )}
        </View>
        {tabs && <View pointerEvents="none" style={{ flex: 1 }} />}
        {children}
      </View>
      {rest && (
        <Traveller
          title={title}
          leading={leading}
          rest={rest}
          back={back}
          y={scrolled}
          status={top}
          room={room}
          aside={tabs}
        />
      )}
    </View>
  );
}

function Traveller({
  title,
  leading,
  rest,
  back,
  y,
  status,
  room,
  aside: atSide,
}: {
  title: string;
  leading?: ReactNode;
  rest: Rest;
  back: boolean;
  y: SharedValue<number>;
  status: number;
  room: number;
  /** It has no place in the middle. */
  aside: boolean;
}) {
  const theme = useTheme();
  const { left, top, width, size, line } = rest;
  const endTop = (BAR - line) / 2;
  const travel = top - endTop;
  // Beside a back button it has to be out of the way before it comes level with it.
  const aside = !back ? [0, travel] : [Math.max(0, top - BAR - 80), Math.max(34, top - BAR)];
  const screen = useWindowDimensions().width;
  const scale = SIZE / size;
  const endWidth = width === undefined ? undefined : Math.min(width, (room - 24) / scale);
  // Changing it means a new layout in every frame, so only for what does not fit.
  const shrinks = width !== undefined && endWidth !== undefined && endWidth < width;
  // A title in the middle stays there, unless it is so long that the buttons push it aside.
  const wide = endWidth === undefined ? 0 : endWidth * scale;
  const endLeft =
    width === undefined || atSide ? (back ? BEFORE + 12 : 32) : Math.max(BEFORE + 12, Math.min((screen - wide) / 2, BEFORE + room - 12 - wide));
  // In the title's own size, which shrinks on the way.
  const height = CAPSULE / scale;
  const side = 16 / scale;
  const capsule = useAnimatedStyle(() => ({
    opacity: interpolate(y.get(), [travel - 24, travel], [0, 1], Extrapolation.CLAMP),
  }));
  const style = useAnimatedStyle(() => {
    const x = interpolate(y.get(), aside, [0, 1], Extrapolation.CLAMP);
    // Shrinks around its middle, for which both have to go together.
    const near = width === undefined ? interpolate(y.get(), [aside[0], travel], [0, 1], Extrapolation.CLAMP) : x;
    return {
      // With the page until it has arrived, and there it stays.
      transform: [
        { translateX: left + (endLeft - left) * x },
        { translateY: Math.max(endTop, top - y.get()) },
        { scale: 1 - near * (1 - scale) },
      ],
      ...(shrinks ? { width: width + (endWidth - width) * x } : null),
    };
  });
  return (
    <Animated.View pointerEvents="none" style={[styles.travel, { top: status, height: line, width, maxWidth: width ?? '80%' }, style]}>
      <Animated.View
        style={[
          {
            position: 'absolute',
            left: -side,
            right: -side,
            top: (line - height) / 2,
            height,
          },
          capsule,
        ]}
      >
        <Floating radius={height / 2} />
      </Animated.View>
      {leading}
      <Animated.Text numberOfLines={1} style={{ flexShrink: 1, color: theme.foreground, fontSize: size, lineHeight: line, fontWeight: '700' }}>
        {title}
      </Animated.Text>
    </Animated.View>
  );
}

/** The room a large title takes at the start of a page. `TopBar` draws the title. */
export function LargeTitle({ back }: { back?: boolean }) {
  const { top } = useSafeAreaInsets();
  return <View style={{ height: top + BAR + LARGE + (back ? ASIDE : 0) + 12 }} />;
}

/**
 * How far a page is scrolled, read on the UI thread. `Scroll` is what has to scroll the page:
 * a list takes it as `renderScrollComponent`. With `large` a large title never stops half way.
 */
export function useCollapse(large?: 'tab' | 'page') {
  const distance = large === undefined ? 0 : LARGE + (large === 'page' ? ASIDE : 0);
  const y = useSharedValue(0);
  const momentumRef = useRef(false);
  const scrollNodeRef = useRef<ScrollViewInstance | null>(null);

  const scrollToTop = useCallback(() => {
    scrollNodeRef.current?.scrollTo({ y: 0, animated: true });
  }, []);

  const Scroll = useMemo(() => {
    const Followed = forwardRef<ScrollViewInstance, ScrollViewProps>(function Followed(
      { onScrollBeginDrag, onScrollEndDrag, onMomentumScrollBegin, onMomentumScrollEnd, ...props },
      ref,
    ) {
      const own = useAnimatedRef<Animated.ScrollView>();
      const front = useContext(Front);
      useScrollOffset(own, y);
      const both = useCallback(
        (node: ScrollViewInstance | null) => {
          scrollNodeRef.current = node;
          own(node as never);
          if (typeof ref === 'function') ref(node);
          else if (ref) ref.current = node;
        },
        [own, ref],
      );
      const snap = (at: number, maxScroll: number) => {
        if (distance <= 0) return;
        // Do not snap short lists that cannot scroll past the large title cleanly.
        if (maxScroll < distance) return;
        if (at > 0 && at < distance) {
          (own.current as unknown as ScrollViewInstance | null)?.scrollTo({ y: at < distance / 2 ? 0 : distance });
        }
      };
      return (
        <Animated.ScrollView
          scrollsToTop={front}
          {...props}
          ref={both as never}
          onScrollBeginDrag={(e) => {
            momentumRef.current = false;
            onScrollBeginDrag?.(e);
          }}
          onMomentumScrollBegin={(e) => {
            momentumRef.current = true;
            onMomentumScrollBegin?.(e);
          }}
          onScrollEndDrag={(e) => {
            onScrollEndDrag?.(e);
            const vy = Math.abs(e.nativeEvent.velocity?.y ?? 0);
            const at = e.nativeEvent.contentOffset.y;
            const maxScroll = e.nativeEvent.contentSize.height - e.nativeEvent.layoutMeasurement.height;
            // Only snap after a slow drag if Android did not start a momentum fling.
            if (vy < 0.1) {
              requestAnimationFrame(() => {
                if (!momentumRef.current) snap(at, maxScroll);
              });
            }
          }}
          onMomentumScrollEnd={(e) => {
            momentumRef.current = false;
            onMomentumScrollEnd?.(e);
            const at = e.nativeEvent.contentOffset.y;
            const maxScroll = e.nativeEvent.contentSize.height - e.nativeEvent.layoutMeasurement.height;
            snap(at, maxScroll);
          }}
        />
      );
    });
    // A plain function: `FlatList` / `FlashList` calls `renderScrollComponent` rather than creating an element.
    const renderScroll = (props: ScrollViewProps) => <Followed {...props} />;
    return renderScroll;
  }, [y, distance]);

  return { y, Scroll, scrollToTop };
}

export const barStyle = { position: 'absolute', left: 0, right: 0, top: 0 } as const;

const styles = StyleSheet.create({
  row: { height: BAR, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16 },
  title: { fontSize: SIZE, fontWeight: '700' },
  travel: { position: 'absolute', left: 0, flexDirection: 'row', alignItems: 'center', gap: 10, transformOrigin: 'left center' },
  fade: { position: 'absolute', left: 0, right: 0, top: 0 },
});
