import { useMemo, type ReactNode } from 'react';
import { StyleSheet, useWindowDimensions } from 'react-native';
import Animated from 'react-native-reanimated';
import { PluginsScreen } from '../features/plugins';
import { SettingsScreen } from '../features/settings';
import { pageMotion } from '../hooks/useOwnTouch';
import { useNavStore } from '../store/navStore';

/** The pages that cover the tabs and the player. */
export function Above() {
  const settings = useNavStore((s) => s.settings);
  const plugins = useNavStore((s) => s.plugins);
  return (
    <>
      {settings && (
        <Sliding>
          <SettingsScreen />
        </Sliding>
      )}
      {plugins && (
        <Sliding>
          <PluginsScreen />
        </Sliding>
      )}
    </>
  );
}

function Sliding({ children }: { children: ReactNode }) {
  const { width } = useWindowDimensions();
  const motion = useMemo(() => pageMotion(width), [width]);
  return (
    <Animated.View {...motion} style={StyleSheet.absoluteFill}>
      {children}
    </Animated.View>
  );
}
