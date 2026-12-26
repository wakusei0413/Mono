import { memo } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { IconButton, PlayButton } from '../../components/Primitives';
import { t } from '../../i18n';
import { Lyrics } from '../../native/parts';
import { core } from '../../store/coreStore';
import type { Player, Track } from '../../types/core';
import { isActive } from '../../utils/playback';
import { showLyricOptions } from '../sound';
import { showTrackMenu } from '../tracks';
import { CommentsPane } from './CommentsPane';
import { SONG, SONG_COVER } from './layout';
import { showQueue } from './QueueSheet';

export const LyricsPane = memo(function LyricsPane({
  player,
  track,
  active,
  comments,
  bottom,
  keyboardOpen = false,
  keyboardInset = 0,
  onCover,
}: {
  player: Player;
  track: Track;
  active: boolean;
  /** Instead of the lyrics. */
  comments: boolean;
  bottom: number;
  keyboardOpen?: boolean;
  keyboardInset?: number;
  onCover: () => void;
}) {
  return (
    <>
      {/* The mini player again, now at the top: everything below belongs to the lyrics. */}
      <View style={styles.song}>
        <Pressable style={styles.songNames} onPress={onCover} accessibilityLabel={t('back')}>
          {/* The place of the cover that flew here. */}
          <View style={{ width: SONG_COVER, height: SONG_COVER }} />
          <View style={{ flex: 1, gap: 1 }}>
            <Text numberOfLines={1} style={{ color: '#fff', fontSize: 16, fontWeight: '600' }}>
              {track.name}
            </Text>
            <Text numberOfLines={1} style={{ color: '#ffffffa8', fontSize: 13 }}>
              {track.artists}
            </Text>
          </View>
        </Pressable>
        <PlayButton active={isActive(player)} size={41} icon={21} color="#fff" background="#ffffff1f" />
        <IconButton name="next" label={t('next')} onPress={() => core.next()} size={44} color="#fff" />
        <IconButton
          name="ellipsis_vertical"
          label={t('more')}
          size={40}
          icon={19}
          color="#ffffffcc"
          onPress={() =>
            showTrackMenu(track, undefined, [
              { icon: 'list_music', text: t('queue'), run: showQueue },
              ...(comments ? [] : [{ icon: 'settings_2' as const, text: t('lyrics_options'), run: showLyricOptions }]),
            ])
          }
        />
      </View>
      {comments && <CommentsPane bottom={bottom} keyboardOpen={keyboardOpen} keyboardInset={keyboardInset} />}
      <Lyrics style={{ flex: 1, marginHorizontal: 24, display: comments ? 'none' : 'flex' }} active={active && !comments} />
    </>
  );
});

const styles = StyleSheet.create({
  song: { flexDirection: 'row', alignItems: 'center', paddingLeft: SONG.left, paddingRight: 10, paddingVertical: SONG.top },
  songNames: { flex: 1, flexDirection: 'row', alignItems: 'center', gap: 12, marginRight: 8 },
});
