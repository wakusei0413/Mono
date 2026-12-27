import { useCallback, useEffect, useRef, useState } from 'react';
import { StyleSheet, Text, useWindowDimensions, View, type ViewInstance } from 'react-native';
import Animated, { useAnimatedStyle } from 'react-native-reanimated';
import { Cover, Icon } from '../../components/Primitives';
import { t } from '../../i18n';
import { useCoreStore } from '../../store/coreStore';
import { useTheme } from '../../theme';
import type { Track } from '../../types/core';
import { tuning } from '../../tuning';
import { useDock, type Handle } from './dock';
import { MINI_COVER, NAMES } from './layout';
import { GONE, MiniPlayer } from './MiniPlayer';

/** The mini player inside of the system's glass above the tab bar, or below the pages of an iPad. */
export function DockedPlayer() {
  const theme = useTheme();
  const player = useCoreStore((s) => s.player);
  const handle = useDock((s) => s.handle);
  const window = useWindowDimensions();
  const slot = useRef<ViewInstance>(null);
  const [{ width, height }, setSize] = useState({ width: 0, height: 0 });

  // The player opens from here. The system moves it, without a word when only its place changes.
  const measure = useCallback(() => {
    slot.current?.measureInWindow((x, y, w, h) => {
      const old = useDock.getState().place;
      if (w > 0 && h > 0 && !(old && old.x === x && old.y === y && old.width === w && old.height === h)) {
        useDock.setState({ place: { x, y, width: w, height: h } });
      }
    });
  }, []);
  useEffect(measure, [measure, window, width, height]);

  const cover = Math.min(MINI_COVER, height - 16);
  const track = player?.track;
  return (
    <View
      ref={slot}
      collapsable={false}
      style={StyleSheet.absoluteFill}
      onTouchStart={measure}
      onLayout={({ nativeEvent: { layout } }) => setSize({ width: layout.width, height: layout.height })}
    >
      {height > 0 && player && track && handle ? (
        <Seen handle={handle}>
          <MiniPlayer
            player={player}
            track={track}
            width={width}
            visible={handle.visible}
            gesture={handle.gesture}
            shiftX={handle.shift}
            buttonsStyle={handle.buttons}
            pressable={handle.pressable}
            onOpen={handle.onOpen}
            front={<Song track={track} size={cover} handle={handle} />}
          />
        </Seen>
      ) : (
        player &&
        height > 0 && (
          <View style={styles.empty}>
            <View style={{ width: cover, alignItems: 'center' }}>
              <Icon name="disc_3" size={21} color={theme.muted} />
            </View>
            <Text numberOfLines={1} style={[styles.title, { color: theme.muted }]}>
              {t('nothing_playing')}
            </Text>
          </View>
        )
      )}
    </View>
  );
}

/** Gone as soon as the page grows out of it, which begins as its picture. */
function Seen({ handle: { open }, children }: { handle: Handle; children: React.ReactNode }) {
  const seen = useAnimatedStyle(() => ({ opacity: open.get() > 0 ? 0 : 1 }));
  return <Animated.View style={[StyleSheet.absoluteFill, seen]}>{children}</Animated.View>;
}

function Song({ track, size, handle: { shift } }: { track: Track; size: number; handle: Handle }) {
  const theme = useTheme();
  const names = useAnimatedStyle(() => ({
    opacity: Math.max(0, 1 - Math.abs(shift.get()) / GONE),
    transform: [{ translateX: shift.get() }],
  }));
  return (
    <>
      <View style={{ marginLeft: 4 }}>
        <Cover url={track.coverUrl} size={size} radius={tuning.coverRadius} />
      </View>
      <Animated.View style={[styles.names, names]}>
        <Text numberOfLines={1} style={[styles.title, { color: theme.foreground }]}>
          {track.name}
        </Text>
        <Text numberOfLines={1} style={[styles.artist, { color: `${theme.foreground}b3` }]}>
          {track.artists}
        </Text>
      </Animated.View>
    </>
  );
}

const styles = StyleSheet.create({
  empty: { flex: 1, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 12, gap: 12 },
  names: { flex: 1, gap: NAMES.mini.gap },
  title: { fontSize: NAMES.mini.title, lineHeight: NAMES.mini.titleLine, fontWeight: '600' },
  artist: { fontSize: NAMES.mini.artist, lineHeight: NAMES.mini.artistLine },
});
