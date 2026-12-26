import { memo, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { GestureDetector, type PanGesture } from 'react-native-gesture-handler';
import { useShallow } from 'zustand/react/shallow';
import { Icon, IconButton, Marquee, PlayButton, SeekTrack } from '../../components/Primitives';
import { useOwnTouch } from '../../hooks/useOwnTouch';
import { usePosition } from '../../hooks/usePosition';
import { t } from '../../i18n';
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
import { HEADER, META } from './layout';
import { showQueue } from './QueueSheet';

const SEEK_HEIGHT = 30;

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
  outerGestures,
  onCollapse,
  onComments,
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
  outerGestures: PanGesture[];
  onCollapse: () => void;
  onComments: () => void;
}) {
  return (
    <>
      <View style={[styles.header, { top: insetTop }]}>
        <IconButton name="chevron_down" label={t('collapse')} onPress={onCollapse} icon={23} color="#fff" />
        <View style={{ flex: 1 }} />
        <SleepIndicator />
        <IconButton name="ellipsis_vertical" label={t('more')} onPress={() => showTrackMenu(track)} icon={19} color="#fff" />
      </View>
      <Meta
        track={track}
        player={player}
        running={visible && motion}
        style={{ top: metaTop, paddingHorizontal: inset }}
        onComments={onComments}
      />
      <View style={{ position: 'absolute', left: inset, top: seekTop, width: cover }}>
        <ChapterBadge player={player} visible={visible} />
        <SeekBar player={player} visible={visible} motion={motion} outer={outerGestures} />
        <Controls player={player} style={{ marginTop: freeButtons }} />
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
        <View style={{ height: SEEK_HEIGHT }}>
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
        <Pressable style={styles.middle} hitSlop={8} onPress={showSound}>
          <Icon name="audio_lines" size={14} color="#ffffff99" />
          <Text style={styles.quality} numberOfLines={1}>
            {dots(qualityName(player.quality ?? quality), player.substitute, takeover && t('local_file'), player.speed !== 1 && speedLabel(player.speed))}
          </Text>
        </Pressable>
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
  track,
  player,
  running,
  style,
  onComments,
}: {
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
  const openAlbum = () => {
    if (album) nav.open(album);
  };
  return (
    <View style={[styles.meta, style]} pointerEvents="box-none">
      <View style={{ flex: 1, gap: 8 }}>
        <Pressable onPress={openAlbum}>
          <Marquee text={track.name} running={running} style={[styles.title, { fontSize: tuning.titleSize }]} />
        </Pressable>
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
      </View>
      <View style={{ alignItems: 'flex-end', gap: 8 }}>
        <Pressable
          style={[styles.counter, { height: 30 }]}
          hitSlop={8}
          accessibilityLabel={t(liked ? 'unlike' : 'like')}
          onPress={() => core.toggleLike(track)}
        >
          <Icon name={liked ? 'heart_filled' : 'heart'} size={19} color={liked ? theme.heart : '#ffffffd1'} />
          {player.likeCount && <Text style={styles.count}>{player.likeCount}</Text>}
        </Pressable>
        <Pressable style={[styles.counter, { height: 22 }]} hitSlop={8} accessibilityLabel={t('comments')} onPress={onComments}>
          <Icon name="message_square" size={16} color="#ffffffb8" />
          {commentsMeta.ready && commentsMeta.total > 0 && <Text style={styles.count}>{commentsMeta.total.toLocaleString()}</Text>}
        </Pressable>
      </View>
    </View>
  );
}

function Controls({ player, style }: { player: Player; style: object }) {
  const mode = player.repeatMode;
  const all = mode === 'ALL';
  return (
    <View style={[styles.controls, style]}>
      <IconButton
        name={all ? 'repeat' : mode === 'ONE' ? 'repeat_one' : 'shuffle'}
        label={t(all ? 'mode_all' : mode === 'ONE' ? 'mode_one' : 'mode_shuffle')}
        onPress={() => core.cycleRepeatMode()}
        size={48}
        color={all ? '#ffffffb3' : '#fff'}
        style={{ backgroundColor: all ? 'transparent' : '#ffffff24' }}
      />
      <IconButton name="previous" label={t('previous')} onPress={() => core.previous()} size={56} icon={26} color="#fff" />
      <PlayButton active={isActive(player)} size={70} icon={31} color="#151719" background="#fff" />
      <IconButton name="next" label={t('next')} onPress={() => core.next()} size={56} icon={26} color="#fff" />
      <IconButton name="list_music" label={t('queue')} onPress={showQueue} size={48} color="#ffffffb3" />
    </View>
  );
}

const styles = StyleSheet.create({
  header: { position: 'absolute', left: 12, right: 12, height: HEADER, flexDirection: 'row', alignItems: 'center' },
  meta: { position: 'absolute', left: 0, right: 0, height: META, flexDirection: 'row', gap: 16, paddingVertical: 12 },
  title: { color: '#ffffffeb', fontWeight: '700', lineHeight: 30 },
  artist: { color: '#ffffffb8', fontSize: 13.5, lineHeight: 22 },
  counter: { flexDirection: 'row', alignItems: 'center', gap: 5 },
  count: { color: '#ffffffb8', fontSize: 13, fontWeight: '600' },
  controls: { flexDirection: 'row', justifyContent: 'space-between', alignItems: 'center', marginHorizontal: -14 },
  labels: { flexDirection: 'row', alignItems: 'center', height: 24 },
  label: { flex: 1, color: '#ffffff99', fontSize: 12, fontVariant: ['tabular-nums'] },
  middle: { flexDirection: 'row', alignItems: 'center', gap: 5, paddingHorizontal: 12, maxWidth: '64%' },
  quality: { flexShrink: 1, color: '#ffffff99', fontSize: 12 },
  end: { textAlign: 'right' },
});
