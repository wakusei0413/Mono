import { Image } from 'expo-image';
import { StatusBar } from 'expo-status-bar';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import { GestureDetector, usePanGesture, useTapGesture } from 'react-native-gesture-handler';
import Animated, {
  cancelAnimation,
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
import { endOf, soft, under } from '../../utils/fluid';
import { DOCKED, useDock } from './dock';
import { computeFlights, computePlayerLayout, HEADER, MINI_AT, MINI_SIDE, SONG_COVER, type Dock, type PlayerLayout, type ViewportSize } from './layout';
import { Box } from './Box';
import { LyricsPane } from './LyricsPane';
import { EmptyMiniPlayer, GONE, MiniPlayer, MiniShadow } from './MiniPlayer';
import { BoxGround } from './MiniGround';
import { SidePane, type Shown } from './SidePane';
import { showQueue } from './QueueSheet';
import { PlayerCoverPane } from './PlayerCoverPane';

/** So wide a screen that lies has room for something beside the cover. */
const HALVES = 1000;

const layoutOf = (size: ViewportSize, insets: { top: number; bottom: number }, dock: Dock | null): PlayerLayout =>
  computePlayerLayout(size, insets, { dock, halves: DOCKED && size.width >= HALVES && size.width > size.height });

const FlyingCrystal = Animated.createAnimatedComponent(Crystal);

/** The mini player, the full page that its box grows into, and the cover that flies between them. */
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
      {player && !keyboardOpen && !DOCKED && <EmptyMiniPlayer {...layoutOf(size, insets, null)} />}
    </>
  );
}

// Outside of the component: as part of it they would be new with every render, and with them each
// animation that uses them would be handed to the UI thread again.

/** From the mini player to the page, and from there to the place above the lyrics. */
function between(mini: number, full: number, top: number, at: number, turned: number) {
  'worklet';
  const to = full + (top - full) * Math.min(1, Math.max(0, turned));
  return mini + (to - mini) * at;
}

/** Where the cover is on its way, for a view of `stageSize`. */
function place({ from, inset, cover, coverTop, song, miniCover }: PlayerLayout, stageSize: number, at: number, turned: number) {
  'worklet';
  // Pulled past the first or the last side, it gives way together with the rest of the page.
  const past = (turned - Math.min(1, Math.max(0, turned))) * (cover + 2 * inset);
  const x = between(from.x + miniCover / 2, inset + cover / 2, song.x + SONG_COVER / 2, at, turned) - past;
  const y = between(from.y + miniCover / 2, coverTop + cover / 2, song.y + SONG_COVER / 2, at, turned);
  return [{ translateX: x - stageSize / 2 }, { translateY: y - stageSize / 2 }, { scale: between(miniCover, cover, SONG_COVER, at, turned) / cover }];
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

/** Holds the crystal where the flat cover is while one takes over from the other. */
function raised({ cover, miniCover }: PlayerLayout, at: number, turned: number) {
  'worklet';
  const free = through(at, [tuning.swap[1], 1]) * (1 - through(turned, tuning.turnAway));
  return -tuning.hang * between(miniCover, cover, SONG_COVER, at, turned) * (1 - free);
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
  const { width } = size;
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  const dock = useDock((s) => s.place);
  const layout = useMemo(() => layoutOf(size, insets, dock), [size, insets, dock]);
  /** 0 is the mini player, 1 the full page. */
  const open = useSharedValue(0);
  /** 0 is the cover, 1 the lyrics. */
  const page = useSharedValue(0);
  /** Where the names in the mini player are while a finger changes the song. */
  const shift = useSharedValue(0);
  // On iOS they are pages like any other, below the player.
  const settingsOpen = useNavStore((s) => !DOCKED && (s.settings || s.plugins));
  const motion = useMotion();
  const effects = useVisualEffects();
  const [target, setTarget] = useState(0);
  const [visible, setVisible] = useState(false);
  /** Far enough open to be caught; in its last bit the mini player below has the touches again. */
  const [near, setNear] = useState(false);
  const [side, setSide] = useState(0);
  const [sides, setSides] = useState({ cover: true, lyrics: false });
  const [comments, setComments] = useState(false);
  const { split } = layout;
  const halves = split !== null;
  /** What the user has beside the cover. */
  const [pane, setPane] = useState<Shown | null>(null);
  /** Fades the crystal in once it is drawn. */
  const drawn = useSharedValue(0);
  // Without lyrics the comments take their place.
  const mute = useCoreStore((s) => s.hasLyrics === false) && track.provider !== LOCAL;

  const sideRef = useRef(0);
  /** Where both were sent last: what a finger caught on the way goes on to when it is let go. */
  const openGoal = useSharedValue(0);
  const pageGoal = useSharedValue(0);
  /** Stopped by a finger that has not moved it yet. */
  const openCaught = useSharedValue(false);
  const pageCaught = useSharedValue(false);
  /** What the finger asks for, also past the ends. */
  const openHand = useSharedValue(0);
  const pageHand = useSharedValue(0);

  const settle = useCallback(
    (to: number, velocity = 0) => {
      'worklet';
      openCaught.set(false);
      openGoal.set(to);
      open.set(withSpring(to, spring(velocity, tuning.box.response)));
      scheduleOnRN(setTarget, to);
    },
    [open, openGoal, openCaught],
  );

  const turn = useCallback(
    (to: number, velocity = 0) => {
      'worklet';
      pageCaught.set(false);
      pageGoal.set(to);
      page.set(withSpring(to, spring(velocity)));
      scheduleOnRN(setSide, to);
    },
    [page, pageGoal, pageCaught],
  );

  // Both sides stand beside each other there.
  useEffect(() => {
    if (halves) turn(0);
  }, [halves, turn]);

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
        if (!on) {
          page.set(0);
          pageGoal.set(0);
        }
        scheduleOnRN(onVisibleChange, on);
      }
    },
  );
  useAnimatedReaction(
    () => open.get() > 0.03,
    (on, before) => {
      if (on !== before) scheduleOnRN(setNear, on);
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

  // The upper edge of the box stays with the finger: it has the way from the mini player to the top.
  const travel = Math.max(1, layout.miniTop);
  // A finger stops the player on its way at once, and has it from there.
  const grab = () => {
    'worklet';
    if (!under(open.get()) || open.get() === openGoal.get()) return;
    cancelAnimation(open);
    openCaught.set(true);
  };
  const take = () => {
    'worklet';
    openCaught.set(false);
    openHand.set(open.get());
  };
  const pull = (e: { changeY: number }) => {
    'worklet';
    openHand.set(openHand.get() - e.changeY / travel);
    open.set(Math.min(1, Math.max(0, openHand.get())));
  };
  const letGo = (e: { velocityY: number }) => {
    'worklet';
    const velocity = -e.velocityY / travel;
    settle(endOf(open.get(), velocity, tuning.flick / travel), velocity);
  };
  const drop = () => {
    'worklet';
    if (openCaught.get()) settle(openGoal.get());
  };

  // Directional offsets keep downward pull on mini player and upward pull on cover page from stealing unintended drags.
  const up = usePanGesture({ activeOffsetY: -10, failOffsetY: 10, failOffsetX: [-14, 14], onBegin: grab, onActivate: take, onUpdate: pull, onDeactivate: letGo, onFinalize: drop });
  const down = usePanGesture({
    // On its way down it can be caught and pushed up again.
    activeOffsetY: target === 1 ? [-10000, 10] : [-10, 10],
    failOffsetY: target === 1 ? [-10, 10000] : [-10000, 10000],
    failOffsetX: [-14, 14],
    enabled: (target === 1 || visible) && side === 0,
    // What is beside the cover scrolls.
    hitSlop: split === null ? undefined : { left: 0, width: split },
    onBegin: grab,
    onActivate: take,
    onUpdate: pull,
    onDeactivate: letGo,
    onFinalize: drop,
  });
  const swipe = usePanGesture({
    // `pointerEvents` does not hold it back: it would take every sideways swipe from the pages below.
    enabled: target === 1 && !halves,
    activeOffsetX: [-12, 12],
    failOffsetY: [-14, 14],
    onBegin: () => {
      'worklet';
      if (!under(page.get())) return;
      cancelAnimation(page);
      pageCaught.set(true);
    },
    onActivate: () => {
      'worklet';
      pageCaught.set(false);
      pageHand.set(page.get());
    },
    onUpdate: (e) => {
      'worklet';
      pageHand.set(pageHand.get() - e.changeX / Math.max(1, width));
      page.set(soft(pageHand.get(), 0, 1, tuning.give));
    },
    onDeactivate: (e) => {
      'worklet';
      const w = Math.max(1, width);
      const velocity = -e.velocityX / w;
      turn(endOf(page.get(), velocity, tuning.flick / w), velocity);
    },
    onFinalize: () => {
      'worklet';
      if (pageCaught.get()) turn(pageGoal.get());
    },
  });
  const tapCover = useTapGesture({
    enabled: target === 1 && side === 0 && !halves,
    onActivate: () => {
      'worklet';
      turn(1);
    },
  });

  const { cover, inset, free, coverTop, metaTop, seekTop, miniTop, miniCover, stage } = layout;

  const unwind = useAnimatedProps(() => ({
    turn: through(open.get(), tuning.turn) * (1 - through(page.get(), tuning.turnAway)),
  }));
  const flat = useAnimatedStyle(() => ({
    opacity: Math.min(1, (1 - mix(open.get(), page.get(), drawn.get())) / 0.3),
    transform: place(layout, cover, open.get(), page.get()),
    borderRadius: (tuning.coverRadius * cover) / between(miniCover, cover, SONG_COVER, open.get(), page.get()),
  }));
  // As small as in the mini player the large picture would flicker: there it is the small one.
  // The small one stays behind it as the rim while it shrinks.
  const large = useAnimatedStyle(() => {
    // Only for the crystal that takes over.
    const part = !effects ? 0 : through(open.get(), tuning.shrink) * (1 - through(page.get(), tuning.shrinkAway));
    const [x, y] = tuning.glass;
    return {
      opacity: interpolate(open.get(), [0.005, 0.03], [0, 1], Extrapolation.CLAMP),
      transform: [{ scaleX: 1 + (x - 1) * part }, { scaleY: 1 + (y - 1) * part }],
    };
  });
  const solid = useAnimatedStyle(() => ({
    opacity: mix(open.get(), page.get(), drawn.get()),
    transform: [{ translateY: raised(layout, open.get(), page.get()) }, ...place(layout, stage, open.get(), page.get())],
  }));
  const shadow = useAnimatedStyle(() => ({ opacity: interpolate(open.get(), [0, 0.06], [1, 0], Extrapolation.CLAMP) }));
  const dark = useAnimatedStyle(() => ({ opacity: interpolate(open.get(), tuning.box.dark, [0, 1], Extrapolation.CLAMP) }));
  const shade = useAnimatedStyle(() => ({ opacity: open.get() * 0.7 }));
  const first = useAnimatedStyle(() => ({
    opacity: interpolate(page.get(), [0, 0.6], [1, 0], Extrapolation.CLAMP),
    transform: [{ translateX: -page.get() * width }],
  }));
  const second = useAnimatedStyle(() => ({
    opacity: interpolate(open.get(), tuning.box.appear, [0, 1], Extrapolation.CLAMP) * interpolate(page.get(), [0.3, 0.9], [0, 1], Extrapolation.CLAMP),
    transform: [{ translateX: (1 - page.get()) * width }, { translateY: (1 - open.get()) * miniTop }],
  }));
  const beside = useAnimatedStyle(() => ({
    opacity: interpolate(open.get(), tuning.box.appear, [0, 1], Extrapolation.CLAMP),
    transform: [{ translateY: (1 - open.get()) * miniTop }],
  }));
  // The buttons are the system's own in the mini player, and stand up to a pixel beside those that fly. Changed
  // at once that would show as a jerk; so one fades into the other in the last bit of the way.
  const buttons = useAnimatedStyle(() => ({ opacity: interpolate(open.get(), [0, tuning.box.hand], [1, 0], Extrapolation.CLAMP) }));

  // One of each for everything that flies.
  const leaving = useAnimatedStyle(() => ({ opacity: interpolate(open.get(), [0, tuning.box.hand / 2, ...tuning.box.turn], [0, 1, 1, 0], Extrapolation.CLAMP) }));
  const staying = useAnimatedStyle(() => ({
    opacity: interpolate(open.get(), tuning.box.turn, [1, 0], Extrapolation.CLAMP) * Math.max(0, 1 - Math.abs(shift.get()) / GONE),
  }));
  const arriving = useAnimatedStyle(() => ({ opacity: interpolate(open.get(), tuning.box.turn, [0, 1], Extrapolation.CLAMP) }));
  const opening = useMemo(
    () => ({ open, flights: computeFlights(size, layout), namesWidth: width - layout.side - layout.sideEnd - layout.names - (MINI_AT.namesEnd - MINI_SIDE), leaving, staying, arriving, shift }),
    [open, size, width, layout, leaving, staying, arriving, shift],
  );
  const outerGestures = useMemo(() => [swipe, down], [swipe, down]);
  /** While it closes, only what is still there of it can be touched. */
  const reach = target === 1 ? 'auto' : near ? 'box-none' : 'none';
  const activeNow = visible && !settingsOpen;
  const openPlayer = useCallback(() => settle(1), [settle]);
  useEffect(() => {
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    if (process.env.EXPO_PUBLIC_TOUR) (require('../../tour') as typeof import('../../tour')).stops.openPlayer = openPlayer;
  }, [openPlayer]);
  const collapsePlayer = useCallback(() => settle(0), [settle]);
  const showCover = useCallback(() => turn(0), [turn]);
  const openComments = useCallback(() => {
    if (halves) return setPane('comments');
    setComments(true);
    turn(1);
  }, [turn, halves]);
  // The system holds the mini player there; what shows here starts out as its picture.
  const shownHere = useAnimatedStyle(() => ({ opacity: DOCKED && open.get() <= 0 ? 0 : 1 }));
  useEffect(() => {
    if (DOCKED) useDock.setState({ handle: { gesture: up, open, shift, buttons, pressable: !near, visible: !visible, onOpen: openPlayer } });
  }, [up, open, shift, buttons, near, visible, openPlayer]);

  const openQueue = useCallback(() => (halves ? setPane('queue') : showQueue()), [halves]);

  return (
    <>
      <StatusBar style={(target === 1 && !settingsOpen) || theme.dark ? 'light' : 'dark'} />
      {!keyboardOpen && !DOCKED && <MiniShadow miniTop={miniTop} side={layout.side} sideEnd={layout.sideEnd} style={shadow} />}
      <Animated.View pointerEvents="none" style={[StyleSheet.absoluteFill, { backgroundColor: '#000' }, shade]} />
      <GestureDetector gesture={swipe}>
        {/* With the keyboard the mini player is gone, and what this holds of it. */}
        <Animated.View style={[StyleSheet.absoluteFill, shownHere, keyboardOpen && target === 0 && { opacity: 0 }]} pointerEvents={reach}>
          <GestureDetector gesture={down}>
            <View style={StyleSheet.absoluteFill} pointerEvents={reach}>
              <Box open={open} size={size} layout={layout}>
                    <BoxGround />
                    <Animated.View pointerEvents="none" style={[StyleSheet.absoluteFill, { backgroundColor: '#1c1d21' }, dark]}>
                      <Backdrop style={StyleSheet.absoluteFill} url={track.coverUrl} active={activeNow && motion} />
                    </Animated.View>

                    <Animated.View pointerEvents="none" style={[styles.flight, { width: cover, height: cover, overflow: 'hidden' }, flat]}>
                      <Image cachePolicy="memory-disk" style={StyleSheet.absoluteFill} source={coverAt(track.coverUrl, miniCover)} />
                      <Animated.View style={[StyleSheet.absoluteFill, large]}>
                        <Image cachePolicy="memory-disk" style={StyleSheet.absoluteFill} source={coverAt(track.coverUrl, cover)} />
                      </Animated.View>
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

                    <Animated.View pointerEvents={target === 1 ? 'box-none' : 'none'} style={[StyleSheet.absoluteFill, first]}>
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
                        open={target === 1}
                        outerGestures={outerGestures}
                        opening={opening}
                        onCollapse={collapsePlayer}
                        onComments={openComments}
                        onQueue={openQueue}
                      />
                    </Animated.View>

                    {split === null ? (
                    <Animated.View pointerEvents={target === 1 && side === 1 ? 'auto' : 'none'} style={[StyleSheet.absoluteFill, { paddingTop: insets.top }, second]}>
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
                    ) : (
                    visible && (
                      <Animated.View
                        pointerEvents={target === 1 ? 'auto' : 'none'}
                        style={[StyleSheet.absoluteFill, { left: split, top: insets.top + HEADER }, beside]}
                      >
                        <SidePane
                          shown={pane}
                          onShow={setPane}
                          local={track.provider === LOCAL}
                          active={activeNow}
                          bottom={insets.bottom}
                          keyboardOpen={keyboardOpen}
                          keyboardInset={keyboardInset}
                        />
                      </Animated.View>
                    )
                    )}
              </Box>
            </View>
          </GestureDetector>
        </Animated.View>
      </GestureDetector>

      {/* On top. The finger that pulls the player open started on it: to take its touches before that is lifted would end the pull. */}
      {!DOCKED && (!keyboardOpen || target === 1) && (
        <View style={StyleSheet.absoluteFill} pointerEvents={target === 1 ? 'none' : 'box-none'}>
          <MiniPlayer
            player={player}
            track={track}
            miniTop={miniTop}
            side={layout.side}
            sideEnd={layout.sideEnd}
            width={width}
            visible={!visible && !keyboardOpen}
            gesture={up}
            shiftX={shift}
            buttonsStyle={buttons}
            pressable={!near}
            onOpen={openPlayer}
          />
        </View>
      )}
    </>
  );
}

const styles = StyleSheet.create({
  flight: { position: 'absolute', left: 0, top: 0 },
});
