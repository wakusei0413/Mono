import { StyleSheet, View } from 'react-native';
import { useTheme, type Theme } from '../../theme';

/** The ground of the mini player, from which the player opens. */
const groundOf = (theme: Theme) => (theme.dark ? theme.surface : theme.canvas);

/** Of the mini player without a song. */
export const miniLook = (theme: Theme) => ({
  backgroundColor: groundOf(theme),
  borderColor: theme.hairline,
  boxShadow: '0 4px 18px rgba(0,0,0,0.14)',
});

/** Around the closed box: its shadow, and its edge as a ring outside of it. */
export const miniRing = (theme: Theme) => ({ boxShadow: `0 0 0 ${StyleSheet.hairlineWidth}px ${theme.hairline}, 0 4px 18px rgba(0,0,0,0.14)` });

/** Below the box; only iOS has something there. */
export const MiniGlass = () => null;

/** Never see-through: it is the box of the mini player as well. */
export function BoxGround() {
  return <View style={[StyleSheet.absoluteFill, { backgroundColor: groundOf(useTheme()) }]} />;
}
