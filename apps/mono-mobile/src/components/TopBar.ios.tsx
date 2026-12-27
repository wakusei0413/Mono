import { createContext, forwardRef, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import type { ScrollViewInstance, ScrollViewProps } from 'react-native';
import Animated, { useAnimatedReaction, useAnimatedRef, useScrollOffset, useSharedValue } from 'react-native-reanimated';
import { scheduleOnRN } from 'react-native-worklets';
import { Front } from '../hooks/useFront';
import type { BarItem, BarSearch, TopBarProps } from './topBarProps';

export type { TitlePlace } from './topBarProps';

/** The navigation bar is the system's, and the pages know its height as that of the status bar. */
export const BAR = 0;
/** The lists make room for the bar by themselves, and what belongs above their rows has to scroll with them. */
export const SYSTEM_BAR = true;

/** What a page wants of the bar above it. */
export type BarWish = { title: string; large: boolean; items: BarItem[]; search?: BarSearch };
export const BarOf = createContext<((wish: BarWish) => void) | null>(null);

const NONE: BarItem[] = [];

/** Draws nothing: tells the system's navigation bar what to show. */
export function TopBar({ title, large = false, under, y, items = NONE, search }: TopBarProps) {
  const tell = useContext(BarOf);
  const still = useSharedValue(0);
  const scrolled = y ?? still;
  // The page has the title itself; the bar takes over when that is gone.
  const [past, setPast] = useState(false);
  useAnimatedReaction(
    () => under !== undefined && scrolled.get() > under + 24,
    (now, before) => {
      if (now !== before) scheduleOnRN(setPast, now);
    },
    [under],
  );
  const shown = under === undefined || past ? title : '';
  useEffect(() => {
    tell?.({ title: shown, large, items, search });
  }, [tell, shown, large, items, search]);
  return null;
}

/** The system's bar has room of its own for it. */
export const LargeTitle = (_: { back?: boolean }) => null;

/** How far a page is scrolled, read on the UI thread. With `large` the system makes room for its bars and moves the title. */
export function useCollapse(large?: 'tab' | 'page') {
  const y = useSharedValue(0);
  const node = useRef<ScrollViewInstance | null>(null);

  const scrollToTop = useCallback(() => {
    node.current?.scrollTo({ y: 0, animated: true });
  }, []);

  const Scroll = useMemo(() => {
    const Followed = forwardRef<ScrollViewInstance, ScrollViewProps>(function Followed(props, ref) {
      const own = useAnimatedRef<Animated.ScrollView>();
      const front = useContext(Front);
      useScrollOffset(own, y);
      const both = useCallback(
        (view: ScrollViewInstance | null) => {
          node.current = view;
          own(view as never);
          if (typeof ref === 'function') ref(view);
          else if (ref) ref.current = view;
        },
        [own, ref],
      );
      return (
        <Animated.ScrollView
          scrollsToTop={front}
          contentInsetAdjustmentBehavior={large ? 'automatic' : 'never'}
          automaticallyAdjustKeyboardInsets
          {...props}
          ref={both as never}
        />
      );
    });
    // A plain function: `FlashList` calls `renderScrollComponent` rather than creating an element.
    const renderScroll = (props: ScrollViewProps) => <Followed {...props} />;
    return renderScroll;
  }, [y, large]);

  return { y, Scroll, scrollToTop };
}

export const barStyle = { position: 'absolute', left: 0, right: 0, top: 0 } as const;
