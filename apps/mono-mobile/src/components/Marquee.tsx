import { useEffect, useState } from 'react';
import { ScrollView, StyleSheet, Text, View, type StyleProp, type TextStyle } from 'react-native';
import Animated, {
  Easing,
  cancelAnimation,
  useAnimatedStyle,
  useSharedValue,
  withDelay,
  withRepeat,
  withSequence,
  withTiming,
} from 'react-native-reanimated';

const GAP = 48;

/** A long text glides smoothly on the UI thread instead of being cut off. */
export function Marquee({ text, style, running }: { text: string; style: StyleProp<TextStyle>; running: boolean }) {
  const [room, setRoom] = useState(0);
  const [measured, setMeasured] = useState<{ text: string; width: number }>({ text: '', width: 0 });
  const x = useSharedValue(0);

  const width = measured.text === text ? measured.width : 0;
  const span = width + GAP;
  const long = room > 0 && width > room + 1;

  useEffect(() => {
    cancelAnimation(x);
    x.set(0);
  }, [text, x]);

  useEffect(() => {
    if (!long || !running) return;
    cancelAnimation(x);
    x.set(0);
    const duration = Math.max(800, span * 28);
    x.set(
      withRepeat(
        withSequence(
          withDelay(1500, withTiming(-span, { duration, easing: Easing.linear })),
          withDelay(1000, withTiming(0, { duration: 0 })),
        ),
        -1,
        false,
      ),
    );
    // Back to its start in sight of the user.
    return () => {
      x.set(withTiming(0, { duration: 200 }));
    };
  }, [long, running, span, text, x]);

  const slide = useAnimatedStyle(() => ({ transform: [{ translateX: x.get() }] }));

  return (
    <View style={styles.container} onLayout={(e) => setRoom(e.nativeEvent.layout.width)}>
      {/* Unbounded horizontal measurer so long strings are never truncated during layout measurement. */}
      <ScrollView
        horizontal
        scrollEnabled={false}
        pointerEvents="none"
        importantForAccessibility="no-hide-descendants"
        style={styles.measurer}
      >
        <Text
          numberOfLines={1}
          style={style}
          onLayout={(e) => {
            const nextWidth = e.nativeEvent.layout.width;
            setMeasured((prev) => (prev.text === text && Math.abs(prev.width - nextWidth) < 0.5 ? prev : { text, width: nextWidth }));
          }}
        >
          {text}
        </Text>
      </ScrollView>
      <Animated.View style={[styles.row, slide]}>
        {/* As wide as it is: what does not fit is cut off by the edge, and glides in whole. */}
        <Text numberOfLines={1} style={[style, long && { width: Math.ceil(width) }]}>
          {text}
        </Text>
        {long && (
          <Text numberOfLines={1} style={[style, styles.copy, { width: Math.ceil(width) }]} importantForAccessibility="no">
            {text}
          </Text>
        )}
      </Animated.View>
    </View>
  );
}

const styles = StyleSheet.create({
  container: { overflow: 'hidden' },
  measurer: { position: 'absolute', opacity: 0, left: 0, top: 0, width: 1, height: 1 },
  row: { flexDirection: 'row', alignItems: 'center' },
  copy: { marginLeft: GAP },
});
