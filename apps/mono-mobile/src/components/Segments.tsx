import type { ReactNode } from 'react';
import { Pressable, StyleSheet, View, type StyleProp, type ViewStyle } from 'react-native';
import { useTheme } from '../theme';

/** Rows that belong together: hairline gaps between them, round corners around the group. */
export function Segments({ children, style }: { children: ReactNode; style?: StyleProp<ViewStyle> }) {
  return <View style={[styles.segments, style]}>{children}</View>;
}

/** One row of `Segments`. */
export function Segment({ onPress, tint, children }: { onPress?: () => void; tint?: string; children: ReactNode }) {
  const theme = useTheme();
  return (
    <Pressable
      onPress={onPress}
      disabled={!onPress}
      android_ripple={theme.ripple}
      style={[styles.segment, { backgroundColor: theme.surface }]}
    >
      {tint && <View style={[StyleSheet.absoluteFill, { backgroundColor: tint }]} />}
      {children}
    </Pressable>
  );
}

const styles = StyleSheet.create({
  segments: { marginHorizontal: 16, gap: 2, borderRadius: 20, overflow: 'hidden' },
  segment: { minHeight: 50, borderRadius: 5, overflow: 'hidden', flexDirection: 'row', alignItems: 'center', paddingHorizontal: 20, paddingVertical: 9 },
});
