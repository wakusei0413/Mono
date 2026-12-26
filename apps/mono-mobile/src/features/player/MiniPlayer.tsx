import { memo, useCallback, useEffect } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { GestureDetector, usePanGesture, useSimultaneousGestures, type PanGesture } from 'react-native-gesture-handler';
import Animated, {
  cancelAnimation,
  Easing,
  useAnimatedStyle,
  useSharedValue,
  withSpring,
  withTiming,
  type AnimatedStyle,
} from 'react-native-reanimated';
import { scheduleOnRN } from 'react-native-worklets';
import { Cover, Icon, IconButton, PlayButton } from '../../components/Primitives';
import { t } from '../../i18n';
import { core } from '../../store/coreStore';
import { useTheme, type Theme } from '../../theme';
import type { Player, Track } from '../../types/core';
import { tuning } from '../../tuning';
import { isActive, positionOf } from '../../utils/playback';
import { MINI, MINI_COVER } from './layout';

const look = (theme: Theme) => ({
  backgroundColor: theme.dark ? theme.surface : theme.canvas,
  borderColor: theme.hairline,
  boxShadow: '0 4px 18px rgba(0,0,0,0.14)',
});

/** Keeps the place of the mini player while there is no song, as on the desktop. */
export function EmptyMiniPlayer({ miniTop }: { miniTop: number }) {
  const theme = useTheme();
  return (
    <View accessible accessibilityLabel={`${t('nothing_playing')}, ${t('choose_track')}`} style={[styles.mini, look(theme), { top: miniTop }]}>
      <View style={[styles.empty, { backgroundColor: `${theme.foreground}14` }]}>
        <Icon name="disc_3" size={21} color={theme.muted} />
      </View>
      <View style={styles.names}>
        <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 15, fontWeight: '500' }}>
          {t('nothing_playing')}
        </Text>
        <Text numberOfLines={1} style={{ color: theme.muted, fontSize: 12.5 }}>
          {t('choose_track')}
        </Text>
      </View>
    </View>
  );
}

export const MiniPlayer = memo(function MiniPlayer({
  player,
  track,
  miniTop,
  width,
  visible,
  gesture,
  coverStyle,
  onOpen,
}: {
  player: Player;
  track: Track;
  miniTop: number;
  width: number;
  visible: boolean;
  gesture: PanGesture;
  coverStyle: AnimatedStyle<{ opacity: number }>;
  onOpen: () => void;
}) {
  const theme = useTheme();
  const shiftX = useSharedValue(0);
  const skipTrack = useCallback((dir: 1 | -1) => {
    if (dir > 0) core.next();
    else core.previous();
  }, []);

  const swipeTrack = usePanGesture({
    activeOffsetX: [-24, 24],
    failOffsetY: [-10, 10],
    onUpdate: (e) => {
      'worklet';
      shiftX.set(Math.max(-44, Math.min(44, e.translationX * 0.45)));
    },
    onDeactivate: (e) => {
      'worklet';
      if (Math.abs(e.translationX) > 56 || Math.abs(e.velocityX) > tuning.flick) {
        scheduleOnRN(skipTrack, e.translationX < 0 ? 1 : -1);
      }
      shiftX.set(withSpring(0, tuning.snap));
    },
    onFinalize: () => {
      'worklet';
      shiftX.set(withSpring(0, tuning.snap));
    },
  });

  const combined = useSimultaneousGestures(gesture, swipeTrack);
  const namesStyle = useAnimatedStyle(() => ({
    transform: [{ translateX: shiftX.value }],
  }));

  return (
    <GestureDetector gesture={combined}>
      <Pressable
        onPress={onOpen}
        android_ripple={theme.ripple}
        accessibilityLabel={t('open_player')}
        style={[
          styles.mini,
          look(theme),
          { top: miniTop },
        ]}
      >
        <Animated.View style={coverStyle}>
          <Cover url={track.coverUrl} size={MINI_COVER} radius={tuning.coverRadius} />
        </Animated.View>
        <Animated.View style={[styles.names, namesStyle]}>
          <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 15, fontWeight: '500' }}>
            {track.name}
          </Text>
          <Text numberOfLines={1} style={{ color: theme.muted, fontSize: 12.5 }}>
            {track.artists}
          </Text>
        </Animated.View>
        <PlayButton active={isActive(player)} size={41} icon={21} color={theme.foreground} background={`${theme.foreground}14`} />
        <IconButton name="next" label={t('next')} onPress={() => core.next()} color={theme.foreground} />
        <MiniProgress player={player} width={width - 16} color={theme.accent} visible={visible} />
      </Pressable>
    </GestureDetector>
  );
});

function MiniProgress({ player, width, color, visible }: { player: Player; width: number; color: string; visible: boolean }) {
  const progress = useSharedValue(0);
  const duration = player.durationMs;
  const playing = visible && player.state === 'PLAYING' && duration > 0;

  useEffect(() => {
    cancelAnimation(progress);
    if (duration <= 0) {
      progress.set(0);
      return;
    }
    const current = Math.min(1, Math.max(0, positionOf(player, Date.now()) / duration));
    progress.set(current);
    if (playing && current < 1) {
      const rate = player.speed > 0 ? player.speed : 1;
      const remainingMs = Math.max(0, ((1 - current) * duration) / rate);
      progress.set(withTiming(1, { duration: remainingMs, easing: Easing.linear }));
    }
    return () => cancelAnimation(progress);
  }, [player, duration, playing, progress]);

  const barStyle = useAnimatedStyle(() => ({
    transform: [{ scaleX: progress.value }],
  }));

  return <Animated.View style={[styles.progress, { width, backgroundColor: color }, barStyle]} />;
}

const styles = StyleSheet.create({
  mini: {
    position: 'absolute',
    left: 8,
    right: 8,
    height: MINI,
    borderRadius: 20,
    borderWidth: StyleSheet.hairlineWidth,
    paddingLeft: 8,
    paddingRight: 4,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 12,
    overflow: 'hidden',
  },
  names: { flex: 1, gap: 1 },
  empty: { width: MINI_COVER, height: MINI_COVER, borderRadius: tuning.coverRadius, alignItems: 'center', justifyContent: 'center' },
  progress: { position: 'absolute', left: 0, bottom: 0, height: 2, transformOrigin: 'left center' },
});
