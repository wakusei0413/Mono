import { memo, useState } from 'react';
import { Pressable, StyleSheet, Text, useWindowDimensions, View, type TextStyle } from 'react-native';
import { GestureDetector, type PanGesture } from 'react-native-gesture-handler';
import { useShallow } from 'zustand/react/shallow';
import { Icon, IconButton, Marquee, PlayButton, Press, SeekTrack } from '../../components/Primitives';
import { useOwnTouch } from '../../hooks/useOwnTouch';
import { usePosition } from '../../hooks/usePosition';
import { t } from '../../i18n';
import { feel } from '../../native/haptics';
import { core, useCoreStore, useLiked } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Player, Track } from '../../types/core';
import { tuning } from '../../tuning';
import { dots, time } from '../../utils/format';
import { isActive } from '../../utils/playback';
import { albumOf, artistsOf } from '../../utils/route';
import { chooseSleep, qualityName, showSound, sleepLabel, speedLabel } from '../sound';
import { showTrackMenu } from '../tracks';
import { ChapterBadge } from './ChaptersSheet';
import { Fly, type Opening } from './Flight';
import { BUTTONS, HEADER, META, MINI_AT, MINI_SIDE, MINI_WIDE, NAMES, SEEK, type Flight } from './layout';

export const PlayerCoverPane = memo(function PlayerCoverPane({
  player,
  track,
  insetTop,
  inset,
  cover,
  metaTop,
  seekTop,
  freeButtons,
  visible,
  motion,
  open: opened,
  outerGestures,
  opening,
  onCollapse,
  onComments,
  onQueue,
}: {
  player: Player;
  track: Track;
  insetTop: number;
  inset: number;
  cover: number;
  metaTop: number;
  seekTop: number;
  freeButtons: number;
  visible: boolean;
  motion: boolean;
  /** Not on its way back to the mini player. */
  open: boolean;
  outerGestures: PanGesture[];
  opening: Opening;
  onCollapse: () => void;
  onComments: () => void;
  onQueue: () => void;
}) {
  const { flights } = opening;
  return (
    <>
      <Fly opening={opening} from={flights.header} style={[styles.header, { top: insetTop }]}>
        <IconButton glass name="chevron_down" label={t('collapse')} onPress={onCollapse} icon={23} color="#fff" />
        <View style={{ flex: 1 }} />
        <SleepIndicator />
        <IconButton glass name="ellipsis_vertical" label={t('more')} onPress={() => showTrackMenu(track)} icon={19} color="#fff" />
      </Fly>
      <Meta
        opening={opening}
        track={track}
        player={player}
        running={visible && motion && opened}
        style={{ top: metaTop, left: inset, width: cover }}
        onComments={onComments}
      />
      <View style={{ position: 'absolute', left: inset, top: seekTop, width: cover }}>
        <Fly opening={opening} from={flights.seek}>
          <ChapterBadge player={player} visible={visible} />
          <SeekBar player={player} visible={visible} motion={motion} outer={outerGestures} />
        </Fly>
        <Controls player={player} opening={opening} onQueue={onQueue} style={{ marginTop: freeButtons }} />
      </View>
    </>
  );
});

/** Material's own slider with its wavy track. It follows the player natively; JavaScript only writes the times. */
function SeekBar({
  player,
  visible,
  motion,
  outer,
}: {
  player: Player;
  visible: boolean;
  motion: boolean;
  /** What would otherwise take the finger along. */
  outer: PanGesture[];
}) {
  const { quality, takeover } = useCoreStore(
    useShallow((s) => ({
      quality: s.settings?.quality,
      takeover: s.settings?.sound.signal.takeover,
    })),
  );
  const [dragged, setDragged] = useState<{ key: string; ms: number } | null>(null);
  const own = useOwnTouch(outer);
  const trackKey = player.track ? `${player.track.provider}:${player.track.id}` : '';
  const draggedMs = visible && dragged?.key === trackKey ? dragged.ms : null;

  return (
    <View>
      <GestureDetector gesture={own}>
        <View style={{ height: SEEK.track }}>
          <SeekTrack
            style={StyleSheet.absoluteFill}
            active={visible}
            motion={motion}
            label={t('progress')}
            onDrag={({ nativeEvent: { ms } }) => setDragged(ms === null ? null : { key: trackKey, ms })}
          />
        </View>
      </GestureDetector>
      <View style={styles.labels}>
        <Elapsed player={player} visible={visible} dragged={draggedMs} />
        <Press style={styles.middle} outer={styles.middleRoom} hitSlop={8} depth={tuning.pressWide} onPress={showSound}>
          <Icon name="audio_lines" size={14} color="#ffffff99" />
          <Text style={styles.quality} numberOfLines={1}>
            {dots(qualityName(player.quality ?? quality), player.substitute, takeover && t('local_file'), player.speed !== 1 && speedLabel(player.speed))}
          </Text>
        </Press>
        <Text style={[styles.label, styles.end]}>{time(player.durationMs)}</Text>
      </View>
    </View>
  );
}

/** Apart from the rest, as it is drawn again every second. */
function Elapsed({ player, visible, dragged }: { player: Player; visible: boolean; dragged: number | null }) {
  const position = usePosition(player, visible);
  return <Text style={styles.label}>{time(dragged ?? position)}</Text>;
}

/** Tells when the music will stop. */
function SleepIndicator() {
  const accent = useTheme().accent;
  const settings = useCoreStore(
    useShallow((s) =>
      s.settings ? { sleepMinutes: s.settings.sleepMinutes, sleepAfterTrack: s.settings.sleepAfterTrack } : null,
    ),
  );
  const on = !!settings && (settings.sleepMinutes !== null || settings.sleepAfterTrack);
  const label = settings ? sleepLabel(settings as Parameters<typeof sleepLabel>[0]) : '';
  return (
    <>
      {on && <Text style={{ color: accent, fontSize: 12 }}>{label}</Text>}
      <IconButton name="moon" label={t('sleep_timer')} onPress={chooseSleep} icon={19} color={on ? accent : '#fff'} />
    </>
  );
}

function Meta({
  opening,
  track,
  player,
  running,
  style,
  onComments,
}: {
  opening: Opening;
  track: Track;
  player: Player;
  running: boolean;
  style: object;
  onComments: () => void;
}) {
  const theme = useTheme();
  const liked = useLiked(track.likeKey);
  const commentsMeta = useCoreStore(
    useShallow((s) => ({ ready: s.comments?.status.type === 'Ready', total: s.comments?.total ?? 0 })),
  );
  const artist = artistsOf(track)[0];
  const album = albumOf(track);
  const { flights } = opening;
  const openAlbum = () => {
    if (album) nav.open(album);
  };
  return (
    <View style={[styles.meta, style]} pointerEvents="box-none">
      <View style={{ flex: 1, gap: NAMES.page.gap }}>
        <Fly opening={opening} from={flights.title} origin="left center" stays was={<Was text={track.name} color={theme.foreground} style={styles.title} from={flights.title} />}>
          <Pressable onPress={openAlbum}>
            <Marquee text={track.name} running={running} style={styles.title} />
          </Pressable>
        </Fly>
        <Fly opening={opening} from={flights.artist} origin="left center" stays was={<Was text={track.artists} color={theme.muted} style={styles.artist} from={flights.artist} />}>
          <Text numberOfLines={1} style={styles.artist}>
            <Text
              onPress={() => {
                if (artist) nav.open({ type: 'Artist', provider: track.provider, id: artist.id });
              }}
            >
              {track.artists}
            </Text>
            {!!track.album && <Text onPress={openAlbum}>{` · ${track.album}`}</Text>}
          </Text>
        </Fly>
      </View>
      <Fly opening={opening} from={flights.likes} style={{ alignItems: 'flex-end', gap: 8 }}>
        <Press
          style={[styles.counter, { height: 30 }]}
          hitSlop={8}
          label={t(liked ? 'unlike' : 'like')}
          onPress={() => {
            feel(liked ? 'tick' : 'confirm');
            core.toggleLike(track);
          }}
        >
          <Icon name={liked ? 'heart_filled' : 'heart'} size={19} color={liked ? theme.heart : '#ffffffd1'} />
          {player.likeCount && <Text style={styles.count}>{player.likeCount}</Text>}
        </Press>
        <Press style={[styles.counter, { height: 22 }]} hitSlop={8} label={t('comments')} onPress={onComments}>
          <Icon name="message_square" size={16} color="#ffffffb8" />
          {commentsMeta.ready && commentsMeta.total > 0 && <Text style={styles.count}>{commentsMeta.total.toLocaleString()}</Text>}
        </Press>
      </Fly>
    </View>
  );
}

/** A name as the mini player shows it, cut off where it is there. */
function Was({ text, color, style, from }: { text: string; color: string; style: TextStyle; from: Flight }) {
  const { width } = useWindowDimensions();
  return (
    <Text numberOfLines={1} style={[style, { color, width: (Math.min(width, MINI_WIDE + 2 * MINI_SIDE) - MINI_AT.names - MINI_AT.namesEnd) / from.scale }]}>
      {text}
    </Text>
  );
}

function Controls({ player, opening, onQueue, style }: { player: Player; opening: Opening; onQueue: () => void; style: object }) {
  const theme = useTheme();
  const { flights } = opening;
  const active = isActive(player);
  const mode = player.repeatMode;
  const all = mode === 'ALL';
  return (
    <View style={[styles.controls, style]}>
      <Fly opening={opening} from={flights.mode}>
        <IconButton
          name={all ? 'repeat' : mode === 'ONE' ? 'repeat_one' : 'shuffle'}
          label={t(all ? 'mode_all' : mode === 'ONE' ? 'mode_one' : 'mode_shuffle')}
          onPress={() => core.cycleRepeatMode()}
          size={BUTTONS.mode}
          color={all ? '#ffffffb3' : '#fff'}
          style={{ backgroundColor: all ? 'transparent' : '#ffffff24' }}
        />
      </Fly>
      <Fly opening={opening} from={flights.previous}>
        <IconButton name="previous" label={t('previous')} onPress={() => core.previous()} size={BUTTONS.step} icon={26} color="#fff" />
      </Fly>
      {/* Above the others, which come out from under it. */}
      <Fly
        opening={opening}
        from={flights.play}
        style={{ zIndex: 1 }}
        was={
          // As the native button is drawn: round while paused, a soft square while playing.
          <View style={[styles.wasButton, { borderRadius: BUTTONS.play * (active ? 0.34 : 0.5), backgroundColor: `${theme.foreground}14` }]}>
            <Icon name={active ? 'pause' : 'play'} size={21 / flights.play.scale} color={theme.foreground} />
          </View>
        }
      >
        <PlayButton active={active} size={BUTTONS.play} icon={31} color="#151719" background="#fff" />
      </Fly>
      <Fly
        opening={opening}
        from={flights.next}
        was={
          <View style={styles.wasButton}>
            <Icon name="next" size={26} color={theme.foreground} />
          </View>
        }
      >
        <IconButton name="next" label={t('next')} onPress={() => core.next()} size={BUTTONS.step} icon={26} color="#fff" />
      </Fly>
      <Fly opening={opening} from={flights.queue}>
        <IconButton name="list_music" label={t('queue')} onPress={onQueue} size={BUTTONS.queue} color="#ffffffb3" />
      </Fly>
    </View>
  );
}

const styles = StyleSheet.create({
  header: { position: 'absolute', left: 12, right: 12, height: HEADER, flexDirection: 'row', alignItems: 'center' },
  meta: { position: 'absolute', height: META, flexDirection: 'row', gap: 16, paddingVertical: NAMES.page.top },
  title: { color: '#ffffffeb', fontSize: NAMES.page.title, fontWeight: '600', lineHeight: NAMES.page.titleLine },
  artist: { color: '#ffffffb8', fontSize: NAMES.page.artist, lineHeight: NAMES.page.artistLine },
  wasButton: { flex: 1, alignItems: 'center', justifyContent: 'center' },
  counter: { flexDirection: 'row', alignItems: 'center', gap: 5 },
  count: { color: '#ffffffb8', fontSize: 13, fontWeight: '600' },
  controls: { flexDirection: 'row', justifyContent: 'space-between', alignItems: 'center', marginHorizontal: -BUTTONS.beyond },
  labels: { flexDirection: 'row', alignItems: 'center', height: SEEK.labels },
  label: { flex: 1, color: '#ffffff99', fontSize: 12, fontVariant: ['tabular-nums'] },
  middle: { flexDirection: 'row', alignItems: 'center', gap: 5, paddingHorizontal: 12 },
  middleRoom: { maxWidth: '64%' },
  quality: { flexShrink: 1, color: '#ffffff99', fontSize: 12 },
  end: { textAlign: 'right' },
});
