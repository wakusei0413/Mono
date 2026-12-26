import { useEffect, useState } from 'react';
import { View } from 'react-native';
import { GestureHandlerRootView } from 'react-native-gesture-handler';
import { ReducedMotionConfig, ReduceMotion } from 'react-native-reanimated';
import { SafeAreaProvider } from 'react-native-safe-area-context';
import { native, useMotion } from './src/core';
import { nav, useNav } from './src/nav';
import { Player } from './src/Player';
import { Settings } from './src/Settings';
import { Layers, Shell, Snackbar } from './src/Shell';

export default function App() {
  const [size, setSize] = useState<{ width: number; height: number } | null>(null);
  const settings = useNav((state) => state.settings);
  const motion = useMotion();
  useEffect(() => {
    const messages = native.addListener('message', ({ text }) => nav.tell(text));
    return () => messages.remove();
  }, []);
  return (
    <GestureHandlerRootView>
      <ReducedMotionConfig mode={motion ? ReduceMotion.System : ReduceMotion.Always} />
      <SafeAreaProvider>
        <View style={{ flex: 1 }} onLayout={({ nativeEvent: { layout } }) => setSize({ width: layout.width, height: layout.height })}>
          <Shell />
          {size && <Player size={size} />}
          {settings && <Settings />}
          <Layers />
          <Snackbar />
        </View>
      </SafeAreaProvider>
    </GestureHandlerRootView>
  );
}
