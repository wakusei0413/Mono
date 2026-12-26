import { Image } from 'expo-image';
import { StatusBar } from 'expo-status-bar';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import { GestureDetector, usePanGesture, useTapGesture } from 'react-native-gesture-handler';
import Animated, {
  Extrapolation,
  interpolate,
  useAnimatedProps,
  useAnimatedReaction,
  useAnimatedStyle,
  useSharedValue,
  withSpring,
  withTiming,
} from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { coverAt } from '../../native/module';
import { Backdrop, Crystal } from '../../native/parts';
import { Level, useBack } from '../../store/backManager';
import { useCoreStore, useMotion, useVisualEffects } from '../../store/coreStore';
import { nav, subscribeCollapsePlayer, useNavStore } from '../../store/navStore';
import { useTheme } from '../../theme';
import { LOCAL, type Player as PlayerState, type Track } from '../../types/core';
import { spring, tuning } from '../../tuning';
import { computePlayerLayout, MINI_COVER, SONG_COVER, type PlayerLayout, type ViewportSize } from './layout';
import { LyricsPane } from './LyricsPane';
import { EmptyMiniPlayer, MiniPlayer } from './MiniPlayer';
import { PlayerCoverPane } from './PlayerCoverPane';

const FlyingCrystal = Animated.createAnimatedComponent(Crystal);

/** The mini player, the full page, and the cover that flies between them. */
export function PlayerOverlay({
  size,
  keyboardOpen = false,
  keyboardInset = 0,
}: {
  size: ViewportSize;
  keyboardOpen?: boolean;
  keyboardInset?: number;
}) {
  const player = useCoreStore((s) => s.player);
  const track = player?.track;
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  if (player && track) {
    return <LoadedPlayer player={player} track={track} size={size} keyboardOpen={keyboardOpen} keyboardInset={keyboardInset} />;
  }
  return (
    <>
      <StatusBar style={theme.dark ? 'light' : 'dark'} />
      {/* Not before the core has told what plays. */}
      {player && !keyboardOpen && <EmptyMiniPlayer miniTop={computePlayerLayout(size, insets).miniTop} />}
    </>
  );
}

// Outside of the component: as part of it they would be new with every render, and with them each
// animation that uses them would be handed to the UI thread again.

/** From the mini player to the page, and from there to the place above the lyrics. */
function between(mini: number, full: number, top: number, at: number, turned: number) {
  'worklet';
  const to = full + (top - full) * turned;
  return mini + (to - mini) * at;
}

/** Where the cover is on its way, for a view of `stageSize`. */
function place({ from, inset, cover, coverTop, song }: PlayerLayout, stageSize: number, at: number, turned: number) {
  'worklet';
  const x = between(from.x + MINI_COVER / 2, inset + cover / 2, song.x + SONG_COVER / 2, at, turned);
  const y = between(from.y + MINI_COVER / 2, coverTop + cover / 2, song.y + SONG_COVER / 2, at, turned);
  return [{ translateX: x - stageSize / 2 }, { translateY: y - stageSize / 2 }, { scale: between(MINI_COVER, cover, SONG_COVER, at, turned) / cover }];
}

function through(value: number, over: number[]) {
  'worklet';
  const part = interpolate(value, over, [0, 1], Extrapolation.CLAMP);
  return part * part * (3 - 2 * part);
}

/** How much of the crystal shows instead of the flat cover. */
function mix(at: number, turned: number, there: number) {
  'worklet';
  return there * through(at, tuning.swap) * (1 - through(turned, tuning.swapAway));
}

/** How much of the texts and buttons shows. */
function arrive(at: number) {
  'worklet';
  return interpolate(at, [tuning.contentFrom, 0.95], [0, 1], Extrapolation.CLAMP);
}

function LoadedPlayer({
  player,
  track,
  size,
  keyboardOpen,
  keyboardInset,
}: {
  player: PlayerState;
  track: Track;
  size: ViewportSize;
  keyboardOpen: boolean;
  keyboardInset: number;
}) {
  const { width, height } = size;
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  /** 0 is the mini player, 1 the full page. */
  const open = useSharedValue(0);
  /** 0 is the cover, 1 the lyrics. */
  const page = useSharedValue(0);
  const settingsOpen = useNavStore((s) => s.settings || s.plugins);
  const motion = useMotion();
  const effects = useVisualEffects();
  const [target, setTarget] = useState(0);
  const [visible, setVisible] = useState(false);
  const [side, setSide] = useState(0);
  const [sides, setSides] = useState({ cover: true, lyrics: false });
  const [comments, setComments] = useState(false);
  /** Fades the crystal in once it is drawn. */
  const drawn = useSharedValue(0);
  // Without lyrics the comments take their place.
  const mute = useCoreStore((s) => s.hasLyrics === false) && track.provider !== LOCAL;

  const sideRef = useRef(0);
  const settle = useCallback(
    (to: number, velocity = 0) => {
      'worklet';
      open.set(withSpring(to, spring(velocity)));
      scheduleOnRN(setTarget, to);
    },
    [open],
  );

  const turn = useCallback(
    (to: number, velocity = 0) => {
      'worklet';
      page.set(withSpring(to, spring(velocity)));
      scheduleOnRN(setSide, to);
    },
    [page],
  );

  useEffect(() => {
    sideRef.current = side;
  }, [side]);

  useEffect(() => {
    if (!effects) drawn.set(0);
  }, [effects, drawn]);

  const onVisibleChange = useCallback((on: boolean) => {
    setVisible(on);
    if (!on) {
      setSide(0);
      setComments(false);
    }
  }, []);

  const onSidesChange = useCallback((next: { cover: boolean; lyrics: boolean }) => {
    setSides(next);
    // A swipe back to the cover resets lyrics/comments mode for the next swipe.
    if (sideRef.current === 0 && !next.lyrics) setComments(false);
  }, []);

  // What is out of sight does not draw.
  useAnimatedReaction(
    () => open.get() > 0,
    (on, before) => {
      if (on !== before) {
        if (!on) page.set(0);
        scheduleOnRN(onVisibleChange, on);
      }
    },
  );
  useAnimatedReaction(
    () => (page.get() < 1 ? 1 : 0) + (page.get() > 0 ? 2 : 0),
    (now, before) => {
      if (now !== before) scheduleOnRN(onSidesChange, { cover: (now & 1) > 0, lyrics: (now & 2) > 0 });
    },
  );

  useEffect(() => subscribeCollapsePlayer(() => settle(0)), [settle]);
  useEffect(() => {
    nav.playing(target === 1);
  }, [target]);
  useEffect(() => () => nav.playing(false), []);

  useBack(Level.Player, target === 1, () => (side === 1 ? turn(0) : settle(0)));

  const pull = (e: { changeY: number }) => {
    'worklet';
    open.set(Math.min(1, Math.max(0, open.get() - e.changeY / Math.max(1, height))));
  };
  const letGo = (e: { velocityY: number }) => {
    'worklet';
    const flick = Math.abs(e.velocityY) > tuning.flick;
    settle(flick ? (e.velocityY < 0 ? 1 : 0) : open.get() > 0.5 ? 1 : 0, -e.velocityY / Math.max(1, height));
  };

  // Directional offsets keep downward pull on mini player and upward pull on cover page from stealing unintended drags.
  const up = usePanGesture({ activeOffsetY: -10, failOffsetY: 10, failOffsetX: [-14, 14], onUpdate: pull, onDeactivate: letGo });
  const down = usePanGesture({
    activeOffsetY: 10,
    failOffsetY: -10,
    failOffsetX: [-14, 14],
    enabled: target === 1 && side === 0,
    onUpdate: pull,
    onDeactivate: letGo,
  });
  const swipe = usePanGesture({
    // `pointerEvents` does not hold it back: it would take every sideways swipe from the pages below.
    enabled: target === 1,
    activeOffsetX: [-12, 12],
    failOffsetY: [-14, 14],
    onUpdate: (e) => {
      'worklet';
      page.set(Math.min(1, Math.max(0, page.get() - e.changeX / Math.max(1, width))));
    },
    onDeactivate: (e) => {
      'worklet';
      const flick = Math.abs(e.velocityX) > tuning.flick;
      turn(flick ? (e.velocityX < 0 ? 1 : 0) : page.get() > 0.5 ? 1 : 0, -e.velocityX / Math.max(1, width));
    },
  });
  const tapCover = useTapGesture({
    enabled: target === 1 && side === 0,
    onActivate: () => {
      'worklet';
      turn(1);
    },
  });

  const layout = useMemo(() => computePlayerLayout(size, insets), [size, insets]);
  const { cover, inset, free, coverTop, metaTop, seekTop, miniTop, stage } = layout;

  const unwind = useAnimatedProps(() => ({
    turn: through(open.get(), tuning.turn) * (1 - through(page.get(), tuning.turnAway)),
  }));
  const flat = useAnimatedStyle(() => ({
    opacity: open.get() === 0 ? 0 : Math.min(1, (1 - mix(open.get(), page.get(), drawn.get())) / 0.3),
    transform: place(layout, cover, open.get(), page.get()),
    borderRadius: (tuning.coverRadius * cover) / between(MINI_COVER, cover, SONG_COVER, open.get(), page.get()),
  }));
  const solid = useAnimatedStyle(() => ({
    opacity: mix(open.get(), page.get(), drawn.get()),
    transform: place(layout, stage, open.get(), page.get()),
  }));
  const sheet = useAnimatedStyle(() => ({
    transform: [{ translateY: (1 - open.get()) * height }],
    borderTopLeftRadius: open.get() < 1 ? 28 : 0,
    borderTopRightRadius: open.get() < 1 ? 28 : 0,
  }));
  const shade = useAnimatedStyle(() => ({ opacity: open.get() * 0.7 }));
  const first = useAnimatedStyle(() => ({
    opacity: arrive(open.get()) * interpolate(page.get(), [0, 0.6], [1, 0], Extrapolation.CLAMP),
    transform: [{ translateX: -page.get() * width }, { translateY: (1 - open.get()) * height }],
  }));
  const second = useAnimatedStyle(() => ({
    opacity: arrive(open.get()) * interpolate(page.get(), [0.3, 0.9], [0, 1], Extrapolation.CLAMP),
    transform: [{ translateX: (1 - page.get()) * width }, { translateY: (1 - open.get()) * height }],
  }));
  const hidden = useAnimatedStyle(() => ({ opacity: open.get() > 0 ? 0 : 1 }));

  const outerGestures = useMemo(() => [swipe, down], [swipe, down]);
  const activeNow = visible && !settingsOpen;
  const openPlayer = useCallback(() => settle(1), [settle]);
  const collapsePlayer = useCallback(() => settle(0), [settle]);
  const showCover = useCallback(() => turn(0), [turn]);
  const openComments = useCallback(() => {
    setComments(true);
    turn(1);
  }, [turn]);

  return (
    <>
      <StatusBar style={(target === 1 && !settingsOpen) || theme.dark ? 'light' : 'dark'} />
      {(!keyboardOpen || target === 1) && (
        <MiniPlayer
          player={player}
          track={track}
          miniTop={miniTop}
          width={width}
          visible={!visible && !keyboardOpen}
          gesture={up}
          coverStyle={hidden}
          onOpen={openPlayer}
        />
      )}

      <Animated.View pointerEvents="none" style={[StyleSheet.absoluteFill, { backgroundColor: '#000' }, shade]} />
      <GestureDetector gesture={swipe}>
        <View style={StyleSheet.absoluteFill} pointerEvents={target === 1 ? 'auto' : 'none'}>
          <GestureDetector gesture={down}>
            <View style={StyleSheet.absoluteFill}>
              <Animated.View style={[StyleSheet.absoluteFill, { backgroundColor: '#1c1d21', overflow: 'hidden' }, sheet]}>
                <Backdrop style={StyleSheet.absoluteFill} url={track.coverUrl} active={activeNow && motion} />
              </Animated.View>

              <Animated.View pointerEvents="none" style={[styles.flight, { width: cover, height: cover, overflow: 'hidden' }, flat]}>
                <Image cachePolicy="memory-disk" style={StyleSheet.absoluteFill} source={coverAt(track.coverUrl, MINI_COVER)} />
                <Image cachePolicy="memory-disk" style={StyleSheet.absoluteFill} source={coverAt(track.coverUrl, cover)} />
              </Animated.View>
              <Animated.View pointerEvents="none" style={[styles.flight, { width: stage, height: stage }, solid]}>
                {effects && (
                  <FlyingCrystal
                    style={StyleSheet.absoluteFill}
                    url={track.coverUrl}
                    playing={motion && player.state === 'PLAYING'}
                    active={activeNow && sides.cover}
                    upright={!motion}
                    animatedProps={unwind}
                    onReady={() => {
                      drawn.set(withTiming(1, { duration: 180 }));
                    }}
                  />
                )}
              </Animated.View>

              {/* Scope tap-to-lyrics strictly to the visual cover box instead of the 1.67x overscan crystal stage. */}
              <GestureDetector gesture={tapCover}>
                <View
                  pointerEvents={target === 1 && side === 0 ? 'auto' : 'none'}
                  style={{ position: 'absolute', left: inset, top: coverTop, width: cover, height: cover }}
                />
              </GestureDetector>

              <Animated.View pointerEvents="box-none" style={[StyleSheet.absoluteFill, first]}>
                <PlayerCoverPane
                  player={player}
                  track={track}
                  insetTop={insets.top}
                  inset={inset}
                  cover={cover}
                  metaTop={metaTop}
                  seekTop={seekTop}
                  freeButtons={free * tuning.room.buttons}
                  visible={activeNow && sides.cover}
                  motion={motion}
                  outerGestures={outerGestures}
                  onCollapse={collapsePlayer}
                  onComments={openComments}
                />
              </Animated.View>

              <Animated.View pointerEvents={side === 1 ? 'auto' : 'none'} style={[StyleSheet.absoluteFill, { paddingTop: insets.top }, second]}>
                <LyricsPane
                  player={player}
                  track={track}
                  active={activeNow && sides.lyrics}
                  comments={comments || mute}
                  bottom={insets.bottom}
                  keyboardOpen={keyboardOpen}
                  keyboardInset={keyboardInset}
                  onCover={showCover}
                />
              </Animated.View>
            </View>
          </GestureDetector>
        </View>
      </GestureDetector>
    </>
  );
}

const styles = StyleSheet.create({
  flight: { position: 'absolute', left: 0, top: 0 },
});
