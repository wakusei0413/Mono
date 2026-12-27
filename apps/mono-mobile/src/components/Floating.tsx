import { StyleSheet, View } from 'react-native';
import { LIFT, useTheme } from '../theme';

/** The ground of what floats above a page, as large as what it is in; on iOS it is the system's glass. */
export function Floating({ radius }: { radius: number }) {
  return <View pointerEvents="none" style={[StyleSheet.absoluteFill, { borderRadius: radius, backgroundColor: useTheme().raised, boxShadow: LIFT }]} />;
}
