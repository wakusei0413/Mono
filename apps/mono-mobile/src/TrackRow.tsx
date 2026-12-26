import { memo } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { useCore, type Note, type Track, type Trend } from './core';
import { dots } from './Items';
import { t } from './text';
import { useTheme } from './theme';
import { showTrackMenu } from './TrackMenu';
import { Cover, Icon } from './widgets';

/** One song in a list; `number` replaces the cover. */
export const TrackRow = memo(function TrackRow({ track, onPlay, number, note, playlist }: {
  track: Track; onPlay: (track: Track) => void; number?: number; note?: Note; /** The user's own playlist that it is in. */ playlist?: string;
}) {
  const theme = useTheme();
  const playing = useCore('player', (player) => player?.track?.id === track.id && player.track.provider === track.provider);
  const liked = useCore('liked', (keys) => !!keys?.has(track.likeKey));
  const more = () => showTrackMenu(track, playlist);
  const top = number !== undefined && number <= 3;
  return (
    <Pressable style={styles.track} android_ripple={{ color: `${theme.foreground}1f` }} onPress={() => onPlay(track)} onLongPress={more}>
      {number === undefined ? <Cover url={track.coverUrl} size={46} radius={theme.controlRadius} /> : (
        <View style={{ width: 38, alignItems: 'center' }}>
          <Text numberOfLines={1} style={{ fontSize: 16, color: top ? theme.accent : theme.muted, fontWeight: top ? '700' : '400' }}>{number}</Text>
          {note?.trend && <Moved trend={note.trend} />}
        </View>
      )}
      <View style={{ flex: 1 }}>
        <View style={styles.line}>
          <Text numberOfLines={1} style={{ flexShrink: 1, color: playing ? theme.accent : theme.foreground, fontSize: 16 }}>{track.name}</Text>
          {track.vip && <Text style={[styles.vip, { color: theme.accent, backgroundColor: `${theme.accent}29` }]}>VIP</Text>}
        </View>
        <View style={styles.line}>
          {liked && <Icon name="heart_filled" size={12} color={theme.heart} />}
          <Text numberOfLines={1} style={{ flexShrink: 1, color: theme.muted, fontSize: 13 }}>{dots(note?.progress && t('heard', note.progress), track.artists, track.album)}</Text>
        </View>
      </View>
      <Pressable onPress={more} accessibilityRole="button" accessibilityLabel={t('more')} android_ripple={{ color: `${theme.foreground}1f`, borderless: true, radius: 22 }} style={styles.more}>
        <Icon name="ellipsis_vertical" size={17} color={theme.muted} />
      </Pressable>
    </Pressable>
  );
});

/** How the song moved on its chart. */
function Moved({ trend }: { trend: Trend }) {
  const theme = useTheme();
  const text = trend.type === 'Up' ? `↑${trend.by}` : trend.type === 'Down' ? `↓${trend.by}` : trend.type === 'Surge' ? `+${trend.percent}%` : trend.type === 'New' ? t('chart_new') : '–';
  const calm = trend.type === 'Down' || trend.type === 'Same';
  return <Text numberOfLines={1} style={{ fontSize: 10, lineHeight: 13, color: calm ? theme.muted : theme.accent }}>{text}</Text>;
}

const styles = StyleSheet.create({
  track: { height: 58, flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 16 },
  more: { width: 44, height: 44, alignItems: 'center', justifyContent: 'center' },
  vip: { fontSize: 10, lineHeight: 12, fontWeight: '600', borderRadius: 4, paddingHorizontal: 4, paddingVertical: 1 },
  line: { flexDirection: 'row', alignItems: 'center', gap: 5 },
});
