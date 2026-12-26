import { Image } from 'expo-image';
import { StatusBar } from 'expo-status-bar';
import { useEffect, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { GestureDetector, usePanGesture, useTapGesture } from 'react-native-gesture-handler';
import Animated, { Extrapolation, interpolate, useAnimatedProps, useAnimatedReaction, useAnimatedStyle, useSharedValue, withSpring, withTiming, type SharedValue } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { Comments } from './Comments';
import { albumOf, artistsOf, call, LOCAL, useCore, useMotion, useVisualEffects, type Player as PlayerState, type Track } from './core';
import { Level, nav, useBack, useNav } from './nav';
import { Backdrop, Crystal, Lyrics } from './parts';
import { showQueue } from './Queue';
import { SeekBar, time, usePosition } from './SeekBar';
import { Sheet, SheetScroll, useClose } from './Sheet';
import { chooseSleep, isSleeping, showLyricOptions, showSound, sleepLabel } from './Sound';
import { t } from './text';
import { useTheme } from './theme';
import { showTrackMenu } from './TrackMenu';
import { spring, tuning } from './tuning';
import { Cover, coverAt, Icon, IconButton, Marquee, PlayButton, Segment, Segments } from './widgets';

const MINI = tuning.mini;
const MINI_COVER = 43;
const HEADER = 56;
/** The cover above the lyrics, and its place there. */
const SONG_COVER = 48;
const SONG = { left: 24, top: 10 };
const META = 84;
/** The progress bar and the buttons, without the space between them. */
const CONTROLS = 124;
/** The stage of the crystal around the cover, times what it draws beyond that (`CRYSTAL_STAGE`, `OVERSCAN` in Kotlin). */
const CRYSTAL = 1.45 * 1.15;

type Size = { width: number; height: number };

const FlyingCrystal = Animated.createAnimatedComponent(Crystal);

/** The mini player, the full page, and the cover that flies between them. */
export function Player({ size }: { size: Size }) {
  const player = useCore('player');
  const track = player?.track;
  return player && track ? <Loaded player={player} track={track} size={size} /> : null;
}

function Loaded({ player, track, size: { width, height } }: { player: PlayerState; track: Track; size: Size }) {
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  /** 0 is the mini player, 1 the full page. */
  const open = useSharedValue(0);
  /** 0 is the cover, 1 the lyrics. */
  const page = useSharedValue(0);
  const settings = useNav((state) => state.settings);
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
  const mute = useCore('hasLyrics') === false && track.provider !== LOCAL;

  const settle = (to: number, velocity = 0) => {
    'worklet';
    open.value = withSpring(to, spring(velocity));
    scheduleOnRN(setTarget, to);
  };
  const turn = (to: number, velocity = 0) => {
    'worklet';
    page.value = withSpring(to, spring(velocity));
    scheduleOnRN(setSide, to);
  };
  useEffect(() => { if (!effects) drawn.value = 0; }, [effects, drawn]);
  // What is out of sight does not draw.
  useAnimatedReaction(() => open.value > 0, (on, before) => { if (on !== before) scheduleOnRN(setVisible, on); });
  useAnimatedReaction(
    () => (page.value < 1 ? 1 : 0) + (page.value > 0 ? 2 : 0),
    (now, before) => { if (now !== before) scheduleOnRN(setSides, { cover: (now & 1) > 0, lyrics: (now & 2) > 0 }); },
  );
  useEffect(() => {
    if (visible) return;
    page.value = 0;
    setSide(0);
  }, [visible, page]);
  useEffect(() => { nav.onCollapse(() => settle(0)); });
  useEffect(() => { nav.playing(target === 1); }, [target]);
  useEffect(() => () => nav.playing(false), []);
  useBack(Level.Player, target === 1, () => (side === 1 ? turn(0) : settle(0)));
  // A swipe from the cover leads to the lyrics again.
  useEffect(() => { if (side === 0 && !sides.lyrics) setComments(false); }, [side, sides.lyrics]);

  const pull = (e: { changeY: number }) => {
    'worklet';
    open.value = Math.min(1, Math.max(0, open.value - e.changeY / height));
  };
  const letGo = (e: { velocityY: number }) => {
    'worklet';
    const flick = Math.abs(e.velocityY) > tuning.flick;
    settle(flick ? (e.velocityY < 0 ? 1 : 0) : open.value > 0.5 ? 1 : 0, -e.velocityY / height);
  };
  const up = usePanGesture({ activeOffsetY: [-10, 10], failOffsetX: [-14, 14], onUpdate: pull, onDeactivate: letGo });
  const down = usePanGesture({ activeOffsetY: [-10, 10], failOffsetX: [-14, 14], enabled: side === 0, onUpdate: pull, onDeactivate: letGo });
  const swipe = usePanGesture({
    // `pointerEvents` does not hold it back: it would take every sideways swipe from the pages below.
    enabled: target === 1,
    activeOffsetX: [-12, 12],
    failOffsetY: [-14, 14],
    onUpdate: (e) => {
      'worklet';
      page.value = Math.min(1, Math.max(0, page.value - e.changeX / width));
    },
    onDeactivate: (e) => {
      'worklet';
      const flick = Math.abs(e.velocityX) > tuning.flick;
      turn(flick ? (e.velocityX < 0 ? 1 : 0) : page.value > 0.5 ? 1 : 0, -e.velocityX / width);
    },
  });
  const tapCover = useTapGesture({ enabled: side === 0, onActivate: () => { 'worklet'; turn(1); } });

  // Every place is known without measuring, so the flight can start with the first frame.
  const cover = Math.min(width * tuning.cover, height - insets.top - insets.bottom - 340);
  const inset = (width - cover) / 2;
  const free = Math.max(0, height - insets.top - insets.bottom - HEADER - cover - META - CONTROLS);
  const { room } = tuning;
  const coverTop = insets.top + HEADER + free * room.cover;
  const metaTop = coverTop + cover + free * room.title;
  const seekTop = metaTop + META + free * room.seek;
  const miniTop = height - insets.bottom - tuning.nav - 4 - MINI;
  const from = { x: 16, y: miniTop + (MINI - MINI_COVER) / 2 };

  const song = { x: SONG.left, y: insets.top + SONG.top };

  // These take the values, not the shared ones: a style only follows those it reads itself.
  /** From the mini player to the page, and from there to the top of the lyrics. */
  const between = (mini: number, full: number, top: number, at: number, turned: number) => {
    'worklet';
    const to = full + (top - full) * turned;
    return mini + (to - mini) * at;
  };
  const place = (stage: number, at: number, turned: number) => {
    'worklet';
    // Around the middle, as both the cover and the larger crystal scale around theirs.
    const x = between(from.x + MINI_COVER / 2, inset + cover / 2, song.x + SONG_COVER / 2, at, turned);
    const y = between(from.y + MINI_COVER / 2, coverTop + cover / 2, song.y + SONG_COVER / 2, at, turned);
    return [{ translateX: x - stage / 2 }, { translateY: y - stage / 2 }, { scale: between(MINI_COVER, cover, SONG_COVER, at, turned) / cover }];
  };
  /** 0 up to the first of `over`, 1 from the second on. */
  const through = (value: number, over: number[]) => {
    'worklet';
    const part = interpolate(value, over, [0, 1], Extrapolation.CLAMP);
    return part * part * (3 - 2 * part);
  };
  const mix = (at: number, turned: number, there: number) => {
    'worklet';
    return there * through(at, tuning.swap) * (1 - through(turned, tuning.swapAway));
  };
  // In step with the flight, so that it is square to the viewer before the flat cover takes over.
  const unwind = useAnimatedProps(() => ({ turn: through(open.value, tuning.turn) * (1 - through(page.value, tuning.turnAway)) }));
  const flat = useAnimatedStyle(() => ({
    // Stays behind the crystal until that is nearly solid, so that nothing shines through.
    opacity: open.value === 0 ? 0 : Math.min(1, (1 - mix(open.value, page.value, drawn.value)) / 0.3),
    transform: place(cover, open.value, page.value),
    borderRadius: (tuning.coverRadius * cover) / between(MINI_COVER, cover, SONG_COVER, open.value, page.value),
  }));
  const stage = cover * CRYSTAL;
  const solid = useAnimatedStyle(() => ({ opacity: mix(open.value, page.value, drawn.value), transform: place(stage, open.value, page.value) }));
  const sheet = useAnimatedStyle(() => ({
    transform: [{ translateY: (1 - open.value) * height }],
    borderTopLeftRadius: open.value < 1 ? 28 : 0,
    borderTopRightRadius: open.value < 1 ? 28 : 0,
  }));
  const shade = useAnimatedStyle(() => ({ opacity: open.value * 0.7 }));
  const arrive = (at: number) => {
    'worklet';
    return interpolate(at, [tuning.contentFrom, 0.95], [0, 1], Extrapolation.CLAMP);
  };
  const first = useAnimatedStyle(() => ({ opacity: arrive(open.value) * interpolate(page.value, [0, 0.6], [1, 0], Extrapolation.CLAMP), transform: [{ translateX: -page.value * width }, { translateY: (1 - open.value) * height }] }));
  const second = useAnimatedStyle(() => ({ opacity: arrive(open.value) * interpolate(page.value, [0.3, 0.9], [0, 1], Extrapolation.CLAMP), transform: [{ translateX: (1 - page.value) * width }, { translateY: (1 - open.value) * height }] }));
  const hidden = useAnimatedStyle(() => ({ opacity: open.value > 0 ? 0 : 1 }));

  return (
    <>
      <StatusBar style={(target === 1 && !settings) || theme.dark ? 'light' : 'dark'} />
      <GestureDetector gesture={up}>
        <Pressable
          onPress={() => settle(1)} accessibilityLabel={t('open_player')}
          style={[styles.mini, { top: miniTop, backgroundColor: theme.dark ? theme.surface : theme.canvas, boxShadow: '0 4px 18px rgba(0,0,0,0.14)' }]}
        >
          <Animated.View style={hidden}><Cover url={track.coverUrl} size={MINI_COVER} radius={tuning.coverRadius} /></Animated.View>
          <View style={styles.names}>
            <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 15, fontWeight: '500' }}>{track.name}</Text>
            <Text numberOfLines={1} style={{ color: theme.muted, fontSize: 12.5 }}>{track.artists}</Text>
          </View>
          <PlayButton player={player} size={41} icon={21} color={theme.foreground} background={`${theme.foreground}14`} />
          <IconButton name="next" label={t('next')} onPress={() => call('next')} color={theme.foreground} />
          <MiniProgress player={player} width={width - 16} color={theme.accent} visible={!visible} />
        </Pressable>
      </GestureDetector>

      <Animated.View pointerEvents="none" style={[StyleSheet.absoluteFill, { backgroundColor: '#000' }, shade]} />
      <GestureDetector gesture={swipe}>
        <View style={StyleSheet.absoluteFill} pointerEvents={target === 1 ? 'auto' : 'none'}>
          <GestureDetector gesture={down}>
            <View style={StyleSheet.absoluteFill}>
              <Animated.View style={[StyleSheet.absoluteFill, { backgroundColor: '#1c1d21', overflow: 'hidden' }, sheet]}>
                <Backdrop style={StyleSheet.absoluteFill} url={track.coverUrl} active={visible && motion} />
              </Animated.View>

              <Animated.View pointerEvents="none" style={[styles.flight, { width: cover, height: cover, overflow: 'hidden' }, flat]}>
                <Image style={StyleSheet.absoluteFill} source={coverAt(track.coverUrl, MINI_COVER)} />
                <Image style={StyleSheet.absoluteFill} source={coverAt(track.coverUrl, 260)} />
              </Animated.View>
              <GestureDetector gesture={tapCover}>
                <Animated.View style={[styles.flight, { width: stage, height: stage }, solid]}>
                  {effects && (
                    <FlyingCrystal
                      style={StyleSheet.absoluteFill} url={track.coverUrl} playing={motion && player.state === 'PLAYING'}
                      active={visible && sides.cover} upright={!motion} animatedProps={unwind} onReady={() => { drawn.value = withTiming(1, { duration: 180 }); }}
                    />
                  )}
                </Animated.View>
              </GestureDetector>

              <Animated.View pointerEvents="box-none" style={[StyleSheet.absoluteFill, first]}>
                <View style={[styles.header, { top: insets.top }]}>
                  <IconButton name="chevron_down" label={t('collapse')} onPress={() => settle(0)} icon={23} color="#fff" />
                  <View style={{ flex: 1 }} />
                  <Sleep />
                  <IconButton name="ellipsis_vertical" label={t('more')} onPress={() => showTrackMenu(track)} icon={19} color="#fff" />
                </View>
                <Meta
                  track={track} player={player} running={visible && sides.cover && motion} style={{ top: metaTop, paddingHorizontal: inset }}
                  onComments={() => { setComments(true); turn(1); }}
                />
                <View style={{ position: 'absolute', left: inset, top: seekTop, width: cover }}>
                  <Chapter player={player} visible={visible && sides.cover} />
                  <SeekBar player={player} visible={visible && sides.cover} outer={[swipe, down]} />
                  <Controls player={player} style={{ marginTop: free * room.buttons }} />
                </View>
              </Animated.View>

              <Animated.View pointerEvents={side === 1 ? 'auto' : 'none'} style={[StyleSheet.absoluteFill, { paddingTop: insets.top }, second]}>
                <LyricsPage player={player} track={track} active={visible && sides.lyrics} comments={comments || mute} bottom={insets.bottom} onCover={() => turn(0)} />
              </Animated.View>
            </View>
          </GestureDetector>
        </View>
      </GestureDetector>
    </>
  );
}

function MiniProgress({ player, width, color, visible }: { player: PlayerState; width: number; color: string; visible: boolean }) {
  const position = usePosition(player, visible);
  return <View style={[styles.progress, { backgroundColor: color, width: player.durationMs ? (width * position) / player.durationMs : 0 }]} />;
}

/** The part of a long video that plays now; leads to all of them. */
function Chapter({ player, visible }: { player: PlayerState; visible: boolean }) {
  const chapters = useCore('chapters');
  const position = usePosition(player, visible);
  if (!chapters?.length) return null;
  const now = chapters.findLast(({ startMs }) => startMs <= position) ?? chapters[0];
  return (
    <Pressable style={styles.chapter} hitSlop={8} accessibilityLabel={t('chapters')} onPress={() => nav.present((closed) => <Chapters player={player} closed={closed} />)}>
      <Icon name="list_music" size={14} color="#ffffffcc" />
      <Text numberOfLines={1} style={{ flexShrink: 1, color: '#ffffffcc', fontSize: 13 }}>{now.title}</Text>
      <Icon name="chevron_right" size={14} color="#ffffff99" />
    </Pressable>
  );
}

function Chapters({ player, closed }: { player: PlayerState; closed: () => void }) {
  return <Sheet title={t('chapters')} onClosed={closed}><SheetScroll><ChapterList player={player} /></SheetScroll></Sheet>;
}

function ChapterList({ player }: { player: PlayerState }) {
  const theme = useTheme();
  const close = useClose();
  const chapters = useCore('chapters') ?? [];
  const position = usePosition(useCore('player') ?? player, true);
  const now = chapters.findLastIndex(({ startMs }) => startMs <= position);
  return (
    <Segments>
      {chapters.map(({ startMs, title }, at) => (
        <Segment key={startMs} tint={at === now ? `${theme.accent}1f` : undefined} onPress={() => { call('seek', startMs); close(); }}>
          <Text style={{ flex: 1, color: at === now ? theme.accent : theme.foreground, fontSize: 15.5 }}>{title}</Text>
          <Text style={{ color: theme.muted, fontSize: 13, marginLeft: 12 }}>{time(startMs)}</Text>
        </Segment>
      ))}
    </Segments>
  );
}

function useLiked(track: Track) {
  return useCore('liked', (keys) => !!keys?.has(track.likeKey));
}

/** Tells when the music will stop. */
function Sleep() {
  const { accent } = useTheme();
  const settings = useCore('settings');
  const on = isSleeping(settings);
  return (
    <>
      {settings && on && <Text style={{ color: accent, fontSize: 12 }}>{sleepLabel(settings)}</Text>}
      <IconButton name="moon" label={t('sleep_timer')} onPress={chooseSleep} icon={19} color={on ? accent : '#fff'} />
    </>
  );
}

function Meta({ track, player, running, style, onComments }: { track: Track; player: PlayerState; running: boolean; style: object; onComments: () => void }) {
  const theme = useTheme();
  const liked = useLiked(track);
  const comments = useCore('comments');
  const artist = artistsOf(track)[0];
  const album = albumOf(track);
  const openAlbum = () => { if (album) nav.open(album); };
  return (
    <View style={[styles.meta, style]} pointerEvents="box-none">
      <View style={{ flex: 1, gap: 8 }}>
        <Pressable onPress={openAlbum}><Marquee text={track.name} running={running} style={[styles.title, { fontSize: tuning.titleSize }]} /></Pressable>
        <Text numberOfLines={1} style={styles.artist}>
          <Text onPress={() => { if (artist) nav.open({ type: 'Artist', provider: track.provider, id: artist.id }); }}>{track.artists}</Text>
          {!!track.album && <Text onPress={openAlbum}>{` · ${track.album}`}</Text>}
        </Text>
      </View>
      <View style={{ alignItems: 'flex-end', gap: 8 }}>
        <Pressable style={[styles.counter, { height: 30 }]} hitSlop={8} accessibilityLabel={t(liked ? 'unlike' : 'like')} onPress={() => call('toggleLike', track)}>
          <Icon name={liked ? 'heart_filled' : 'heart'} size={19} color={liked ? theme.heart : '#ffffffd1'} />
          {player.likeCount && <Text style={styles.count}>{player.likeCount}</Text>}
        </Pressable>
        <Pressable style={[styles.counter, { height: 22 }]} hitSlop={8} accessibilityLabel={t('comments')} onPress={onComments}>
          <Icon name="message_square" size={16} color="#ffffffb8" />
          {comments?.status.type === 'Ready' && comments.total > 0 && <Text style={styles.count}>{comments.total.toLocaleString()}</Text>}
        </Pressable>
      </View>
    </View>
  );
}

function Controls({ player, style }: { player: PlayerState; style: object }) {
  const mode = player.repeatMode;
  const all = mode === 'ALL';
  return (
    <View style={[styles.controls, style]}>
      <IconButton
        name={all ? 'repeat' : mode === 'ONE' ? 'repeat_one' : 'shuffle'} label={t(all ? 'mode_all' : mode === 'ONE' ? 'mode_one' : 'mode_shuffle')}
        onPress={() => call('cycleRepeatMode')} size={48} color={all ? '#ffffffb3' : '#fff'} style={{ backgroundColor: all ? 'transparent' : '#ffffff24' }}
      />
      <IconButton name="previous" label={t('previous')} onPress={() => call('previous')} size={56} icon={26} color="#fff" />
      <PlayButton player={player} size={70} icon={31} color="#151719" background="#fff" />
      <IconButton name="next" label={t('next')} onPress={() => call('next')} size={56} icon={26} color="#fff" />
      <IconButton name="list_music" label={t('queue')} onPress={showQueue} size={48} color="#ffffffb3" />
    </View>
  );
}

function LyricsPage({ player, track, active, comments, bottom, onCover }: {
  player: PlayerState; track: Track; active: boolean; /** Instead of the lyrics. */ comments: boolean; bottom: number; onCover: () => void;
}) {
  return (
    <>
      {/* The mini player again, now at the top: everything below belongs to the lyrics. */}
      <View style={styles.song}>
        <Pressable style={styles.songNames} onPress={onCover} accessibilityLabel={t('back')}>
          {/* The place of the cover that flew here. */}
          <View style={{ width: SONG_COVER, height: SONG_COVER }} />
          <View style={{ flex: 1, gap: 1 }}>
            <Text numberOfLines={1} style={{ color: '#fff', fontSize: 16, fontWeight: '600' }}>{track.name}</Text>
            <Text numberOfLines={1} style={{ color: '#ffffffa8', fontSize: 13 }}>{track.artists}</Text>
          </View>
        </Pressable>
        <PlayButton player={player} size={41} icon={21} color="#fff" background="#ffffff1f" />
        <IconButton name="next" label={t('next')} onPress={() => call('next')} size={44} color="#fff" />
        <IconButton
          name="ellipsis_vertical" label={t('more')} size={40} icon={19} color="#ffffffcc"
          onPress={() => showTrackMenu(track, undefined, [
            { icon: 'list_music', text: t('queue'), run: showQueue },
            ...(comments ? [] : [{ icon: 'settings_2' as const, text: t('lyrics_options'), run: showLyricOptions }]),
          ])}
        />
      </View>
      {comments && <Comments bottom={bottom} />}
      <Lyrics style={{ flex: 1, marginHorizontal: 24, display: comments ? 'none' : 'flex' }} active={active && !comments} />
    </>
  );
}

const styles = StyleSheet.create({
  mini: { position: 'absolute', left: 8, right: 8, height: MINI, borderRadius: 20, paddingLeft: 8, paddingRight: 4, flexDirection: 'row', alignItems: 'center', gap: 12, overflow: 'hidden' },
  names: { flex: 1, gap: 1 },
  progress: { position: 'absolute', left: 0, bottom: 0, height: 2 },
  flight: { position: 'absolute', left: 0, top: 0 },
  header: { position: 'absolute', left: 12, right: 12, height: HEADER, flexDirection: 'row', alignItems: 'center' },
  meta: { position: 'absolute', left: 0, right: 0, height: META, flexDirection: 'row', gap: 16, paddingVertical: 12 },
  title: { color: '#ffffffeb', fontWeight: '700', lineHeight: 30 },
  artist: { color: '#ffffffb8', fontSize: 13.5, lineHeight: 22 },
  chapter: { position: 'absolute', top: -34, left: 0, maxWidth: '100%', flexDirection: 'row', alignItems: 'center', gap: 6, height: 28, borderRadius: 14, paddingHorizontal: 11, backgroundColor: '#ffffff1f' },
  counter: { flexDirection: 'row', alignItems: 'center', gap: 5 },
  count: { color: '#ffffffb8', fontSize: 13, fontWeight: '600' },
  controls: { flexDirection: 'row', justifyContent: 'space-between', alignItems: 'center', marginHorizontal: -14 },
  song: { flexDirection: 'row', alignItems: 'center', paddingLeft: SONG.left, paddingRight: 10, paddingVertical: SONG.top },
  songNames: { flex: 1, flexDirection: 'row', alignItems: 'center', gap: 12, marginRight: 8 },
});
