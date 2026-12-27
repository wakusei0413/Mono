import { useEffect, useState } from 'react';
import { View } from 'react-native';
import { GestureHandlerRootView } from 'react-native-gesture-handler';
import { ReducedMotionConfig, ReduceMotion } from 'react-native-reanimated';
import { SafeAreaProvider } from 'react-native-safe-area-context';
import { PlayerOverlay } from './src/features/player';
import { PluginsScreen } from './src/features/plugins';
import { SettingsScreen } from './src/features/settings';
import { useKeyboardInset, useKeyboardVisible } from './src/hooks/useKeyboard';
import { announceUpdates } from './src/features/settings/updates';
import { formatUserError } from './src/i18n';
import { interfaceWorks, native } from './src/native/module';
import { Layers, Shell, Snackbar } from './src/navigation';
import { attachBackHandler } from './src/store/backManager';
import { initCoreBridge, useMotion } from './src/store/coreStore';
import { nav, useNavStore } from './src/store/navStore';
import { ThemeProvider } from './src/theme';

// eslint-disable-next-line @typescript-eslint/no-require-imports
if (process.env.EXPO_PUBLIC_TOUR) (require('./src/tour') as typeof import('./src/tour')).start();

export default function App() {
  const [fullSize, setFullSize] = useState<{ width: number; height: number } | null>(null);
  const [viewportHeight, setViewportHeight] = useState(0);
  const settings = useNavStore((state) => state.settings);
  const plugins = useNavStore((state) => state.plugins);
  const motion = useMotion();
  const keyboardOpen = useKeyboardVisible();
  const keyboardInset = useKeyboardInset(viewportHeight, fullSize?.height ?? viewportHeight);

  useEffect(() => {
    const cleanupBridge = initCoreBridge();
    const cleanupBack = attachBackHandler();
    const messages = native.addListener('message', ({ text, isError }) => nav.tell(isError ? formatUserError(text) : text));
    const endUpdates = announceUpdates();
    const works = setTimeout(interfaceWorks, 3000);
    return () => {
      clearTimeout(works);
      endUpdates();
      messages.remove();
      cleanupBack();
      cleanupBridge();
    };
  }, []);

  return (
    <GestureHandlerRootView style={{ flex: 1 }}>
      <ReducedMotionConfig mode={motion ? ReduceMotion.System : ReduceMotion.Always} />
      <SafeAreaProvider>
        <ThemeProvider>
          <View
            style={{ flex: 1 }}
            onLayout={({ nativeEvent: { layout } }) => {
              setViewportHeight(layout.height);
              if (keyboardOpen) return;
              setFullSize((prev) =>
                prev && Math.abs(prev.width - layout.width) < 1 && Math.abs(prev.height - layout.height) < 1
                  ? prev
                  : { width: layout.width, height: layout.height },
              );
            }}
          >
            <Shell keyboardOpen={keyboardOpen} keyboardInset={keyboardInset} />
            {fullSize && <PlayerOverlay size={fullSize} keyboardOpen={keyboardOpen} keyboardInset={keyboardInset} />}
            {settings && <SettingsScreen />}
            {plugins && <PluginsScreen />}
            <Layers />
            <Snackbar keyboardOpen={keyboardOpen} keyboardInset={keyboardInset} />
          </View>
        </ThemeProvider>
      </SafeAreaProvider>
    </GestureHandlerRootView>
  );
}
