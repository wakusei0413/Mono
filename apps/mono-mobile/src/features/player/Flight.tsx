import type { ReactNode } from 'react';
import { StyleSheet, View, type StyleProp, type ViewStyle } from 'react-native';
import Animated, { Extrapolation, interpolate, useAnimatedStyle, type AnimatedStyle, type SharedValue } from 'react-native-reanimated';
import { tuning } from '../../tuning';
import { offsetOf, type Flight, type Flights } from './layout';

/** How far the player is open, and where everything on its page comes from. */
export type Opening = {
  open: SharedValue<number>;
  flights: Flights;
  /** Room of the names in the mini player. */
  namesWidth: number;
  /** For what looks as in the mini player, and for what looks as on the page. */
  leaving: AnimatedStyle<{ opacity: number }>;
  /** The same for the names, which the mini player has from here, also while it is closed. */
  staying: AnimatedStyle<{ opacity: number }>;
  /** How far a finger that changes the song has moved the names there. */
  shift: SharedValue<number>;
  arriving: AnimatedStyle<{ opacity: number }>;
};

/**
 * Something on the page that comes out of the mini player: closed it stands where `from` says, and open
 * it is at home. What the mini player has as well is one thing all the way: `was` is how it looks there,
 * drawn in the very same place and size, so that only its colors change while it flies. What the mini
 * player lacks comes in at the end, over the part `fade` of the opening.
 */
export function Fly({
  opening: { open, leaving, staying, arriving, shift },
  from,
  was,
  stays = false,
  fade = tuning.box.appear,
  origin = 'center',
  style,
  children,
}: {
  opening: Opening;
  from: Flight;
  was?: ReactNode;
  /** It is not handed to the mini player at the end, and so cannot jump there. */
  stays?: boolean;
  fade?: number[];
  origin?: 'center' | 'left center';
  style?: StyleProp<ViewStyle>;
  children: ReactNode;
}) {
  const shared = was !== undefined;
  const flight = useAnimatedStyle(() => {
    const at = open.get();
    const { x, y } = offsetOf(at, from);
    return {
      opacity: shared ? 1 : interpolate(at, fade, [0, 1], Extrapolation.CLAMP),
      transform: [{ translateX: x + (stays ? shift.get() : 0) }, { translateY: y }, { scale: 1 + (from.scale - 1) * (1 - at) }],
    };
  });
  return (
    <Animated.View pointerEvents="box-none" style={[style, { transformOrigin: origin }, flight]}>
      {shared ? (
        <>
          <Animated.View style={arriving}>{children}</Animated.View>
          <Animated.View pointerEvents="none" importantForAccessibility="no-hide-descendants" style={[StyleSheet.absoluteFill, stays ? staying : leaving]}>
            <View style={StyleSheet.absoluteFill}>{was}</View>
          </Animated.View>
        </>
      ) : (
        children
      )}
    </Animated.View>
  );
}
