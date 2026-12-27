import { memo, useCallback, useEffect, useRef, type ReactNode } from 'react';
import { PixelRatio, Pressable, StyleSheet, Text, View } from 'react-native';
import { GestureDetector, usePanGesture, useSimultaneousGestures, type PanGesture } from 'react-native-gesture-handler';
import Animated, {
  useAnimatedStyle,
  useSharedValue,
  withSequence,
  withSpring,
  withTiming,
  type AnimatedStyle,
  type SharedValue,
} from 'react-native-reanimated';
import { scheduleOnRN } from 'react-native-worklets';
import { Icon, IconButton, PlayButton } from '../../components/Primitives';
import { t } from '../../i18n';
import { feel } from '../../native/haptics';
import { core } from '../../store/coreStore';
import { useTheme } from '../../theme';
import type { Player, Track } from '../../types/core';
import { spring, tuning } from '../../tuning';
import { rubber } from '../../utils/fluid';
import { isActive, positionOf, progressStep } from '../../utils/playback';
import { MINI, MINI_COVER, MINI_RADIUS, NAMES } from './layout';
import { MiniGlass, miniLook, miniRing } from './MiniGround';

/** So far the finger goes to change the song, and so far away its name is gone. */
const SKIP = 56;
export const GONE = 90;
/** A song that has not changed by then comes back (ms). */
const SAME_AFTER = 320;

/** What is around the box while it is closed: its shadow, and its edge as a ring outside of it. */
export function MiniShadow({ miniTop, side, sideEnd, style }: { miniTop: number; side: number; sideEnd: number; style: AnimatedStyle<{ opacity: number }> }) {
  const theme = useTheme();
  return (
    <Animated.View
      pointerEvents="none"
      style={[
        styles.mini,
        styles.bare,
        { top: miniTop, left: side, right: sideEnd },
        miniRing(theme),
        style,
      ]}
    >
      <MiniGlass />
    </Animated.View>
  );
}

/** Keeps the place of the mini player while there is no song, as on the desktop. */
export function EmptyMiniPlayer({ miniTop, side, sideEnd }: { miniTop: number; side: number; sideEnd: number }) {
  const theme = useTheme();
  return (
    <View accessible accessibilityLabel={`${t('nothing_playing')}, ${t('choose_track')}`} style={[styles.mini, styles.row, miniLook(theme), { top: miniTop, left: side, right: sideEnd }]}>
      <MiniGlass />
      <View style={[styles.empty, { backgroundColor: `${theme.foreground}14` }]}>
        <Icon name="disc_3" size={21} color={theme.muted} />
      </View>
      <View style={styles.names}>
        <Text numberOfLines={1} style={{ color: theme.foreground, ...styles.title }}>
          {t('nothing_playing')}
        </Text>
        <Text numberOfLines={1} style={{ color: theme.muted, ...styles.artist }}>
          {t('choose_track')}
        </Text>
      </View>
    </View>
  );
}

/**
 * The buttons and the touches. The box, the cover and the names below them are those of the page, which
 * shrinks to them: a box of its own would show as a second edge on the way, and handing over as a jerk.
 */
export const MiniPlayer = memo(function MiniPlayer({
  player,
  track,
  miniTop,
  side = 0,
  sideEnd = 0,
  width,
  visible,
  gesture,
  shiftX,
  buttonsStyle,
  pressable,
  onOpen,
  front,
}: {
  player: Player;
  track: Track;
  /** Left out where the system places it. */
  miniTop?: number;
  side?: number;
  sideEnd?: number;
  width: number;
  visible: boolean;
  gesture: PanGesture;
  /** Where the names are while a finger changes the song. */
  shiftX: SharedValue<number>;
  buttonsStyle: AnimatedStyle<{ opacity: number }>;
  /** Not while its buttons are out of sight. */
  pressable: boolean;
  onOpen: () => void;
  /** The cover and the names, where it does not lie on those of the page. */
  front?: ReactNode;
}) {
  const theme = useTheme();
  /** The finger's way from where it took the name, and whether letting go changes the song. */
  const hand = useSharedValue(0);
  const armed = useSharedValue(false);
  const sent = useSharedValue(false);
  /** The side the next name comes from, until it is there. */
  const due = useRef<1 | 0 | -1>(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  const arrive = useCallback(() => {
    clearTimeout(timer.current);
    if (due.current === 0) return;
    const start = due.current * GONE;
    due.current = 0;
    shiftX.set(withSequence(withTiming(start, { duration: 0 }), withSpring(0, spring())));
  }, [shiftX]);

  const skipTrack = useCallback(
    (dir: 1 | -1) => {
      due.current = dir;
      clearTimeout(timer.current);
      timer.current = setTimeout(arrive, SAME_AFTER);
      if (dir > 0) core.next();
      else core.previous();
    },
    [arrive],
  );

  const trackKey = `${track.provider}:${track.id}`;
  useEffect(() => arrive(), [trackKey, arrive]);
  useEffect(() => () => clearTimeout(timer.current), []);

  const swipeTrack = usePanGesture({
    activeOffsetX: [-24, 24],
    failOffsetY: [-10, 10],
    onActivate: () => {
      'worklet';
      hand.set(0);
      armed.set(false);
      sent.set(false);
    },
    onUpdate: (e) => {
      'worklet';
      hand.set(hand.get() + e.changeX);
      shiftX.set(rubber(hand.get(), 120));
      const far = Math.abs(hand.get()) > SKIP;
      if (far !== armed.get()) {
        armed.set(far);
        if (far) scheduleOnRN(feel, 'snap');
      }
    },
    onDeactivate: (e) => {
      'worklet';
      const way = Math.sign(hand.get());
      // A flick back takes it back.
      const go = Math.abs(e.velocityX) > tuning.flick ? Math.sign(e.velocityX) === way : armed.get();
      if (!go || way === 0) return;
      sent.set(true);
      shiftX.set(withSpring(way * GONE, spring(e.velocityX)));
      scheduleOnRN(skipTrack, way < 0 ? 1 : -1);
    },
    onFinalize: () => {
      'worklet';
      if (!sent.get() && shiftX.get() !== 0) shiftX.set(withSpring(0, tuning.snap));
      sent.set(false);
    },
  });

  const combined = useSimultaneousGestures(gesture, swipeTrack);

  return (
    <GestureDetector gesture={combined}>
      {/* Around the button: its corners cut off the ripple as well. */}
      <View style={miniTop === undefined ? StyleSheet.absoluteFill : [styles.mini, styles.bare, { top: miniTop, left: side, right: sideEnd }]}>
        <Animated.View pointerEvents={pressable ? 'auto' : 'none'} style={[styles.inside, buttonsStyle]}>
          <Pressable onPress={onOpen} android_ripple={theme.ripple} accessibilityLabel={t('open_player')} style={styles.row}>
            {front ?? <View style={styles.names} />}
            <View style={styles.buttons}>
              <PlayButton bare active={isActive(player)} size={41} icon={21} color={theme.foreground} background={`${theme.foreground}14`} />
              <IconButton name="next" label={t('next')} onPress={() => core.next()} color={theme.foreground} />
            </View>
            <MiniProgress player={player} width={width - side - sideEnd} color={theme.accent} visible={visible} />
          </Pressable>
        </Animated.View>
      </View>
    </GestureDetector>
  );
});

/**
 * Moves a pixel at a time. An animation would draw every frame of a whole song for a line that
 * moves a few pixels per second, and take that time from whatever is being scrolled.
 */
function MiniProgress({ player, width, color, visible }: { player: Player; width: number; color: string; visible: boolean }) {
  const progress = useSharedValue(0);
  const duration = player.durationMs;
  const playing = visible && player.state === 'PLAYING' && duration > 0;

  useEffect(() => {
    const move = () => progress.set(duration > 0 ? Math.min(1, Math.max(0, positionOf(player, Date.now()) / duration)) : 0);
    move();
    if (!playing) return;
    const timer = setInterval(move, progressStep(duration / player.speed, PixelRatio.getPixelSizeForLayoutSize(width)));
    return () => clearInterval(timer);
  }, [player, duration, playing, progress, width]);

  const barStyle = useAnimatedStyle(() => ({
    transform: [{ scaleX: progress.get() }],
  }));

  return <Animated.View style={[styles.progress, { width, backgroundColor: color }, barStyle]} />;
}

const styles = StyleSheet.create({
  mini: {
    position: 'absolute',
    height: MINI,
    borderRadius: MINI_RADIUS,
    borderWidth: StyleSheet.hairlineWidth,
    overflow: 'hidden',
  },
  inside: { flex: 1 },
  bare: { borderWidth: 0 },
  row: { flex: 1, paddingLeft: 8, paddingRight: 4, flexDirection: 'row', alignItems: 'center', gap: 12 },
  names: { flex: 1, gap: NAMES.mini.gap },
  title: { fontSize: NAMES.mini.title, lineHeight: NAMES.mini.titleLine, fontWeight: '600' },
  artist: { fontSize: NAMES.mini.artist, lineHeight: NAMES.mini.artistLine },
  buttons: { flexDirection: 'row', alignItems: 'center', gap: 12 },
  empty: { width: MINI_COVER, height: MINI_COVER, borderRadius: tuning.coverRadius, alignItems: 'center', justifyContent: 'center' },
  progress: { position: 'absolute', left: 0, bottom: 0, height: 2, transformOrigin: 'left center' },
});
