import { useCallback, useEffect, useRef, useState } from 'react';
import { Pressable, ScrollView, StyleSheet, Text, View, type ScrollViewInstance, type ViewProps } from 'react-native';
import { Spinner } from '../components/Primitives';
import { t } from '../i18n';
import { core, useCoreStore } from '../store/coreStore';
import type { LyricLine, Player } from '../types/core';
import { lineAt, untilNextLine } from '../utils/lyrics';
import { positionOf } from '../utils/playback';

const NO_LINES: LyricLine[] = [];
/** How far down the current line stands. */
const PLACE = 0.32;
/** After a finger has scrolled, the lyrics stay there for so long (ms). */
const HANDS_OFF = 3000;

/** The line being sung, told when it changes. */
function useLine(player: Player | null | undefined, lines: LyricLine[], offset: number, active: boolean): number {
  const [at, setAt] = useState(-1);
  useEffect(() => {
    if (!player || !active) return;
    let timer: ReturnType<typeof setTimeout>;
    const tick = () => {
      const position = positionOf(player, Date.now()) + offset;
      setAt(lineAt(lines, position));
      const wait = untilNextLine(lines, position);
      if (player.state === 'PLAYING' && wait !== null) timer = setTimeout(tick, wait / player.speed + 5);
    };
    timer = setTimeout(tick, 0);
    return () => clearTimeout(timer);
  }, [player, lines, offset, active]);
  return at;
}

/** Plain lyrics that scroll line by line, until the Rust core draws them on both platforms. A tap on a line goes there. */
export function Lyrics({ style, active }: ViewProps & { active: boolean }) {
  const player = useCoreStore((s) => s.player);
  const lines = useCoreStore((s) => s.lyrics) ?? NO_LINES;
  const has = useCoreStore((s) => s.hasLyrics);
  const offset = useCoreStore((s) => s.lyricOffset) ?? 0;
  const at = useLine(player, lines, offset, active);

  const scroll = useRef<ScrollViewInstance>(null);
  const places = useRef<number[]>([]);
  const height = useRef(0);
  const touched = useRef(0);
  const goTo = useCallback((line: number, animated: boolean) => {
    const y = line < 0 ? 0 : places.current[line];
    if (y !== undefined) scroll.current?.scrollTo({ y: Math.max(0, y - height.current * PLACE), animated });
  }, []);

  useEffect(() => {
    places.current = [];
    touched.current = 0;
    scroll.current?.scrollTo({ y: 0, animated: false });
  }, [lines]);
  useEffect(() => {
    if (Date.now() - touched.current > HANDS_OFF) goTo(at, true);
  }, [at, goTo]);

  if (!lines.length) {
    return (
      <View style={[style, styles.middle]}>{has === false ? <Text style={styles.none}>{t('no_lyrics')}</Text> : <Spinner size={28} />}</View>
    );
  }
  const touch = () => {
    touched.current = Date.now();
  };
  return (
    <View
      style={style}
      onLayout={({ nativeEvent: { layout } }) => {
        height.current = layout.height;
      }}
    >
      <ScrollView ref={scroll} scrollsToTop={false} showsVerticalScrollIndicator={false} onScrollBeginDrag={touch} onScrollEndDrag={touch} onMomentumScrollEnd={touch} contentContainerStyle={styles.content}>
        {lines.map((line, index) => (
          <Pressable
            key={index}
            onLayout={({ nativeEvent: { layout } }) => {
              places.current[index] = layout.y;
              if (index === at) goTo(at, false);
            }}
            onPress={() => {
              touched.current = 0;
              core.seek(Math.max(0, line.startMs - offset));
            }}
            style={[styles.line, line.alignEnd && styles.end]}
          >
            <Text style={[styles.text, line.alignEnd && styles.right, index !== at && styles.off]}>{line.text || '♪'}</Text>
            {[line.background, line.romaji, line.translation].map(
              (text, place) =>
                !!text && (
                  <Text key={place} style={[styles.small, line.alignEnd && styles.right, index !== at && styles.off]}>
                    {text}
                  </Text>
                ),
            )}
          </Pressable>
        ))}
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  middle: { alignItems: 'center', justifyContent: 'center' },
  none: { color: '#ffffff99', fontSize: 16 },
  content: { paddingTop: 12, paddingBottom: 360 },
  line: { paddingHorizontal: 24, paddingVertical: 11, gap: 4 },
  end: { alignItems: 'flex-end' },
  right: { textAlign: 'right' },
  text: { color: '#fff', fontSize: 27, lineHeight: 35, fontWeight: '700' },
  small: { color: '#ffffffd9', fontSize: 16, lineHeight: 22 },
  off: { opacity: 0.38 },
});
