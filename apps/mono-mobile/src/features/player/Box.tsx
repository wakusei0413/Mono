import { StyleSheet } from 'react-native';
import Animated, { useAnimatedStyle } from 'react-native-reanimated';
import type { BoxProps } from './boxProps';
import { cornerOf, MINI } from './layout';

/**
 * The box grows on all sides without a new layout in every frame: two views as large as the screen, of
 * which the outer one cuts off what is above the box and the inner one what is below. Being narrower is
 * a scale. What they hold is moved back, and so stands still. Every corner is round and equally so, also
 * those out of sight: only then the GPU cuts them out without a mask of the whole screen.
 */
export function Box({ open, size: { width, height }, layout: { miniTop, side }, children }: BoxProps) {
  const upper = useAnimatedStyle(() => {
    const at = open.get();
    const scale = 1 - ((1 - at) * 2 * side) / width;
    return {
      borderRadius: cornerOf(at) / scale,
      transform: [{ translateY: (1 - at) * miniTop }, { scale }],
    };
  });
  const lower = useAnimatedStyle(() => {
    const at = open.get();
    const scale = 1 - ((1 - at) * 2 * side) / width;
    return {
      borderRadius: cornerOf(at) / scale,
      transform: [{ translateY: (MINI + (height - MINI) * at) / scale - height }],
    };
  });
  const still = useAnimatedStyle(() => {
    const at = open.get();
    const scale = 1 - ((1 - at) * 2 * side) / width;
    return {
      transform: [
        {
          translateY: height - (MINI + (height - MINI) * at + (1 - at) * miniTop) / scale,
        },
        { scale: 1 / scale },
      ],
    };
  });
  return (
    <Animated.View pointerEvents="box-none" style={[StyleSheet.absoluteFill, styles.clip, styles.top, upper]}>
      <Animated.View pointerEvents="box-none" style={[StyleSheet.absoluteFill, styles.clip, styles.top, lower]}>
        <Animated.View pointerEvents="box-none" style={[StyleSheet.absoluteFill, styles.top, still]}>
          {children}
        </Animated.View>
      </Animated.View>
    </Animated.View>
  );
}

const styles = StyleSheet.create({
  clip: { overflow: 'hidden' },
  top: { transformOrigin: 'center top' },
});
