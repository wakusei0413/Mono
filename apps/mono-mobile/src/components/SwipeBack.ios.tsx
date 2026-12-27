import type { ReactNode } from 'react';
import { StyleSheet } from 'react-native';
import { GestureDetector, usePanGesture } from 'react-native-gesture-handler';
import Animated, { useAnimatedStyle, useSharedValue, withSpring, type SharedValue } from 'react-native-reanimated';
import { scheduleOnRN } from 'react-native-worklets';
import { usePageRoom } from '../hooks/useWide';
import { spring } from '../tuning';
import { project } from '../utils/fluid';

/** How far a page is pulled away (0 to 1), and whether the one below it is to be seen for that. */
export type Pull = { part: SharedValue<number>; on: SharedValue<boolean> };
export type SwipeBackProps = { onBack: () => void; enabled?: boolean; pull?: Pull; children: ReactNode };

/** The strip at the left edge of the screen in which the gesture starts. */
const EDGE = 36;

/** A page that a finger from the left edge of the screen pulls away, as everywhere on iOS. */
export function SwipeBack({ onBack, enabled = true, pull, children }: SwipeBackProps) {
  const { width } = usePageRoom();
  const x = useSharedValue(0);
  const gone = useSharedValue(false);

  const swipe = usePanGesture({
    enabled,
    hitSlop: { left: 0, width: EDGE },
    activeOffsetX: 8,
    failOffsetX: -8,
    failOffsetY: [-24, 24],
    onActivate: () => {
      'worklet';
      if (gone.get()) return;
      pull?.part.set(0);
      pull?.on.set(true);
    },
    onUpdate: (e) => {
      'worklet';
      if (gone.get()) return;
      x.set(Math.max(0, e.translationX));
      pull?.part.set(Math.max(0, e.translationX) / width);
    },
    onDeactivate: (e) => {
      'worklet';
      if (gone.get()) return;
      const back = !e.canceled && x.get() + project(e.velocityX) > width / 2;
      gone.set(back);
      const to = back ? 1 : 0;
      pull?.part.set(withSpring(to, { ...spring(e.velocityX / width), overshootClamping: true }));
      x.set(
        withSpring(to * width, { ...spring(e.velocityX), overshootClamping: true }, (finished) => {
          if (!finished) return;
          if (back) scheduleOnRN(onBack);
          else pull?.on.set(false);
        }),
      );
    },
  });
  const moved = useAnimatedStyle(() => ({ transform: [{ translateX: x.get() }], shadowOpacity: x.get() > 0 ? 0.25 : 0 }));

  return (
    <GestureDetector gesture={swipe}>
      <Animated.View style={[styles.page, moved]}>{children}</Animated.View>
    </GestureDetector>
  );
}

const styles = StyleSheet.create({
  page: { flex: 1, shadowColor: '#000', shadowRadius: 16, shadowOffset: { width: -4, height: 0 } },
});
