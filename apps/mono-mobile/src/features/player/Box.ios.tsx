import { StyleSheet } from 'react-native';
import Animated, { useAnimatedStyle } from 'react-native-reanimated';
import type { BoxProps } from './boxProps';
import { cornerOf } from './layout';

/**
 * One view that changes its size. A scale, as on Android, would blur what it holds: here everything inside
 * of a scaled view that cuts off is drawn at its scaled size first. What it holds has a size of its own, so
 * only the box itself is laid out anew.
 */
export function Box({ open, size: { width, height }, layout: { miniTop, side, sideEnd, mini, miniRadius }, children }: BoxProps) {
  const box = useAnimatedStyle(() => {
    const at = open.get();
    return {
      left: (1 - at) * side,
      top: (1 - at) * miniTop,
      width: width - (1 - at) * (side + sideEnd),
      height: mini + (height - mini) * at,
      borderRadius: cornerOf(at, miniRadius),
    };
  });
  const still = useAnimatedStyle(() => {
    const at = open.get();
    return { left: (at - 1) * side, top: (at - 1) * miniTop };
  });
  return (
    <Animated.View pointerEvents="box-none" style={[styles.box, box]}>
      <Animated.View pointerEvents="box-none" style={[styles.still, { width, height }, still]}>
        {children}
      </Animated.View>
    </Animated.View>
  );
}

const styles = StyleSheet.create({
  box: { position: 'absolute', overflow: 'hidden' },
  still: { position: 'absolute' },
});
