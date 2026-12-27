import { useEffect } from 'react';
import { StyleSheet, useWindowDimensions, View } from 'react-native';
import { GestureDetector, usePanGesture } from 'react-native-gesture-handler';
import Animated, { FadeInDown, FadeOutDown, useAnimatedStyle, useSharedValue, withSpring } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { SnackCard } from '../components/Primitives';
import { useDock } from '../features/player/dock';
import { WIDE } from '../hooks/useWide';
import { t } from '../i18n';
import { nav, useNavStore, type Snack } from '../store/navStore';
import { spring, tuning } from '../tuning';
import { project, rubber } from '../utils/fluid';

/** What is above every page: sheets, dialogs, menus. */
export function Layers() {
  const layers = useNavStore((s) => s.layers);
  return layers.map(({ key, render }) => (
    <View key={key} style={StyleSheet.absoluteFill} pointerEvents="box-none">
      {render(() => nav.dismiss(key))}
    </View>
  ));
}

/** Width of a message on a tablet. */
const SNACK = 480;

export function Snackbar({ keyboardOpen = false, keyboardInset = 0 }: { keyboardOpen?: boolean; keyboardInset?: number }) {
  const insets = useSafeAreaInsets();
  const { width, height } = useWindowDimensions();
  const dock = useDock((s) => s.place);
  const snack = useNavStore((s) => s.snack);

  useEffect(() => {
    if (!snack) return;
    const timer = setTimeout(() => nav.untell(snack.key), snack.action ? 10000 : 4000);
    return () => clearTimeout(timer);
  }, [snack]);

  if (!snack) return null;
  const bottom = keyboardOpen ? keyboardInset + 16 : dock ? height - dock.y + 16 : insets.bottom + tuning.nav + tuning.mini + 16;
  // Above the mini player, wherever that stands.
  const middle = dock ? dock.x + dock.width / 2 : width / 2;
  return (
    <Animated.View key={snack.key} entering={FadeInDown.duration(180)} exiting={FadeOutDown.duration(160)} style={[styles.snack, { bottom }, width >= WIDE && { left: middle - SNACK / 2, right: undefined, width: SNACK }]}>
      <Dismissable snack={snack} />
    </Animated.View>
  );
}

/** Leaves the way it came when it is pushed down. */
function Dismissable({ snack }: { snack: Snack }) {
  const y = useSharedValue(0);
  const { untell } = nav;
  const push = usePanGesture({
    activeOffsetY: [-8, 8],
    failOffsetX: [-24, 24],
    onUpdate: (e) => {
      'worklet';
      y.set(e.translationY > 0 ? e.translationY : rubber(e.translationY, 40));
    },
    onDeactivate: (e) => {
      'worklet';
      if (e.translationY + project(e.velocityY) > 48) {
        y.set(withSpring(120, spring(e.velocityY)));
        scheduleOnRN(untell, snack.key);
      } else {
        y.set(withSpring(0, spring(e.velocityY)));
      }
    },
  });
  const pushed = useAnimatedStyle(() => ({ transform: [{ translateY: y.get() }] }));
  return (
    <GestureDetector gesture={push}>
      <Animated.View style={pushed}>
        <SnackCard
          text={snack.text}
          action={snack.action && (snack.action.label ?? t('undo'))}
          onAction={() => {
            nav.untell(snack.key);
            snack.action?.run();
          }}
        />
      </Animated.View>
    </GestureDetector>
  );
}

const styles = StyleSheet.create({
  snack: { position: 'absolute', left: 12, right: 12 },
});
