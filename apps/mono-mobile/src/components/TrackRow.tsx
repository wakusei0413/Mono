import { memo, useCallback } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { useWide } from '../hooks/useWide';
import { t } from '../i18n';
import { useCoreStore, useLiked } from '../store/coreStore';
import { useTheme } from '../theme';
import type { Note, Track, Trend } from '../types/core';
import { dots, time } from '../utils/format';
import { Icon } from './Icon';
import { Cover } from './Primitives';

/** One song in a list; `number` replaces the cover. Decoupled from TrackMenu via `onMore`. */
export const TrackRow = memo(function TrackRow({
  track,
  onPlay,
  onMore,
  number,
  note,
}: {
  track: Track;
  onPlay: (track: Track) => void;
  onMore: (track: Track) => void;
  number?: number;
  note?: Note;
}) {
  const theme = useTheme();
  const playing = useCoreStore((s) => s.player?.track?.id === track.id && s.player.track.provider === track.provider);
  const liked = useLiked(track.likeKey);
  const handlePlay = useCallback(() => onPlay(track), [onPlay, track]);
  const more = useCallback(() => onMore(track), [onMore, track]);
  const wide = useWide();
  const top = number !== undefined && number <= 3;
  return (
    <Pressable style={styles.track} android_ripple={theme.ripple} onPress={handlePlay} onLongPress={more}>
      {playing && <View pointerEvents="none" style={[styles.playingBg, { backgroundColor: theme.playingBg }]} />}
      {number === undefined ? (
        <Cover url={track.coverUrl} size={46} radius={theme.controlRadius} />
      ) : (
        <View style={styles.rank}>
          <Text numberOfLines={1} style={[styles.rankNum, { color: top ? theme.accent : theme.muted, fontWeight: top ? '700' : '400' }]}>
            {number}
          </Text>
          {note?.trend && <Moved trend={note.trend} />}
        </View>
      )}
      <View style={styles.body}>
        <View style={styles.line}>
          {playing && <Icon name="audio_lines" size={13} color={theme.accent} />}
          <Text
            numberOfLines={1}
            style={[styles.title, { color: playing ? theme.accent : theme.foreground, fontWeight: playing ? '600' : '400' }]}
          >
            {track.name}
          </Text>
          {track.vip && <Text style={[styles.vip, { color: theme.accent, backgroundColor: theme.vipBg }]}>VIP</Text>}
        </View>
        <View style={styles.line}>
          {liked && <Icon name="heart_filled" size={12} color={theme.heart} />}
          <Text numberOfLines={1} style={[styles.subtitle, { color: theme.muted }]}>
            {dots(note?.progress && t('heard', note.progress), track.artists, !wide && track.album)}
          </Text>
        </View>
      </View>
      {wide && (
        <>
          <Text numberOfLines={1} style={[styles.album, { color: theme.muted }]}>
            {track.album}
          </Text>
          <Text style={[styles.length, { color: theme.muted }]}>{track.durationMs > 0 ? time(track.durationMs) : ''}</Text>
        </>
      )}
      <Pressable
        onPress={more}
        accessibilityRole="button"
        accessibilityLabel={t('more')}
        android_ripple={theme.rippleBorderless}
        style={styles.more}
      >
        <Icon name="ellipsis_vertical" size={17} color={theme.muted} />
      </Pressable>
    </Pressable>
  );
});

/** How the song moved on its chart. */
function Moved({ trend }: { trend: Trend }) {
  const theme = useTheme();
  const text =
    trend.type === 'Up'
      ? `↑${trend.by}`
      : trend.type === 'Down'
        ? `↓${trend.by}`
        : trend.type === 'Surge'
          ? `+${trend.percent}%`
          : trend.type === 'New'
            ? t('chart_new')
            : '–';
  const calm = trend.type === 'Down' || trend.type === 'Same';
  return (
    <Text numberOfLines={1} style={[styles.trendText, { color: calm ? theme.muted : theme.accent }]}>
      {text}
    </Text>
  );
}

const styles = StyleSheet.create({
  track: { height: 58, flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 16 },
  playingBg: { position: 'absolute', left: 8, right: 8, top: 2, bottom: 2, borderRadius: 14 },
  rank: { width: 38, alignItems: 'center' },
  rankNum: { fontSize: 16 },
  body: { flex: 3 },
  album: { flex: 2, fontSize: 14 },
  length: { width: 48, textAlign: 'right', fontSize: 14, fontVariant: ['tabular-nums'] },
  title: { flexShrink: 1, fontSize: 16 },
  subtitle: { flexShrink: 1, fontSize: 13 },
  trendText: { fontSize: 10, lineHeight: 13 },
  more: { width: 44, height: 44, alignItems: 'center', justifyContent: 'center' },
  vip: { fontSize: 10, lineHeight: 12, fontWeight: '600', borderRadius: 4, paddingHorizontal: 4, paddingVertical: 1 },
  line: { flexDirection: 'row', alignItems: 'center', gap: 5 },
});
