import { Image } from 'expo-image';
import { memo, useCallback } from 'react';
import { Pressable, StyleSheet, Text, useWindowDimensions, View } from 'react-native';
import Animated from 'react-native-reanimated';
import { useAbreast } from '../hooks/useWide';
import { t } from '../i18n';
import { coverAt } from '../native/module';
import { prepareCoverForPage } from '../store/coreStore';
import { nav } from '../store/navStore';
import { useTheme } from '../theme';
import { tuning } from '../tuning';
import type { Card } from '../types/core';
import { dots } from '../utils/format';
import type { Pair } from '../utils/list';
import { Icon, type IconName } from './Icon';
import { appearing, Cover } from './Primitives';

/** A playlist, album or artist as a list row, with the brand of its platform in a mixed list. */
export const CardRow = memo(function CardRow({
  card,
  brand,
  onPress,
}: {
  card: Card;
  brand?: IconName;
  onPress?: (card: Card) => void;
}) {
  const theme = useTheme();
  const detail = dots(card.trackCount > 0 && t('track_count', card.trackCount), card.subtitle);
  const handlePressIn = useCallback(
    () => prepareCoverForPage(card.coverUrl, card.route.type === 'Artist'),
    [card.coverUrl, card.route.type],
  );
  const handlePress = useCallback(() => (onPress ? onPress(card) : nav.open(card.route, false, card)), [onPress, card]);
  return (
    <Pressable style={styles.card} android_ripple={theme.ripple} onPressIn={handlePressIn} onPress={handlePress}>
      <Cover url={card.coverUrl} size={48} radius={card.route.type === 'Artist' ? 24 : theme.controlRadius} />
      <View style={styles.cardBody}>
        <Text numberOfLines={1} style={[styles.cardTitle, { color: theme.foreground }]}>
          {card.title}
        </Text>
        <View style={styles.line}>
          {brand && <Icon name={brand} size={12} color={theme.muted} />}
          {!!detail && (
            <Text numberOfLines={1} style={[styles.cardDetail, { color: theme.muted }]}>
              {detail}
            </Text>
          )}
        </View>
      </View>
    </Pressable>
  );
});

export const CoverPair = memo(
  function CoverPair({ pair, brandOf }: Pair & { brandOf?: (card: Card) => IconName | undefined }) {
    const { width } = useWindowDimensions();
    const abreast = useAbreast();
    const tileWidth = (width - 32 - 12 * (abreast - 1)) / abreast;
    return (
      <View style={styles.pair}>
        {pair.map((card) => (
          <Tile
            key={card.id}
            round={card.route.type === 'Artist'}
            width={tileWidth}
            title={card.title}
            detail={dots(card.trackCount > 0 && t('track_count', card.trackCount), card.subtitle)}
            cover={card.coverUrl}
            playCount={card.playCount}
            stack={card.route.type === 'Playlist'}
            brand={brandOf?.(card)}
            onPressIn={() => prepareCoverForPage(card.coverUrl, card.route.type === 'Artist')}
            onPress={() => nav.open(card.route, false, card)}
          />
        ))}
      </View>
    );
  },
  // The pairs are made anew each time, the cards in them are not.
  (a, b) => a.brandOf === b.brandOf && a.pair.length === b.pair.length && a.pair.every((card, at) => card === b.pair[at]),
);

// A tile under the finger, without a worklet of its own for every one of a wall. It waits a moment, as the
// finger may only want to scroll.
const DOWN = {
  transform: [{ scale: tuning.pressTile }],
  transitionProperty: 'transform',
  transitionDuration: 110,
  transitionDelay: 40,
  transitionTimingFunction: 'ease-out',
} as const;
const UP = { ...DOWN, transform: [{ scale: 1 }], transitionDuration: 260, transitionDelay: 0 } as const;

export const Tile = memo(function Tile({
  title,
  cover,
  playCount,
  brand,
  stack,
  round,
  blank,
  detail,
  fixedTitleHeight,
  width,
  onPressIn,
  onPress,
  onLongPress,
}: {
  title: string;
  cover: string | null;
  playCount?: string | null;
  /** Marks the platform in a mixed wall. */
  brand?: IconName;
  /** A pile of covers instead of a single one: this holds songs and isn't one. */
  stack?: boolean;
  /** An artist: a round picture over centered text, as on the desktop. */
  round?: boolean;
  /** Stands in for a missing cover. */
  blank?: IconName;
  /** A second line; when provided the tile sizes to its text unless `fixedTitleHeight` is set. */
  detail?: string;
  fixedTitleHeight?: boolean;
  width: number;
  onPressIn?: () => void;
  onPress: () => void;
  onLongPress?: () => void;
}) {
  const theme = useTheme();
  const evenTitle = fixedTitleHeight ?? detail === undefined;
  const size = round ? width * 0.86 : width;
  const mark = brand && (
    // On the edge of a round picture, whose corners are cut off.
    <View style={[styles.brand, round && { top: undefined, left: undefined, right: size * 0.146 - 11, bottom: size * 0.146 - 11 }]}>
      <Icon name={brand} size={13} color="#fff" />
    </View>
  );
  return (
    <Pressable onPressIn={onPressIn} onPress={onPress} onLongPress={onLongPress}>
      {({ pressed }) => (
        <Animated.View style={[styles.tile, { width }, pressed ? DOWN : UP]}>
          {stack && (
            <View style={styles.stack}>
              <View style={[styles.sheet, { width: width * 0.76, backgroundColor: `${theme.foreground}2e` }]} />
              <View style={[styles.sheet, { width: width * 0.88, backgroundColor: `${theme.foreground}5c` }]} />
            </View>
          )}
          <View style={round && styles.round}>
            <View
              style={[
                styles.tileCover,
                { width: size, height: size, borderRadius: round ? size / 2 : theme.coverRadius, backgroundColor: theme.surface },
              ]}
            >
              {/* Some charts have no cover of their own. */}
              {cover ? (
                <Image {...appearing(coverAt(cover, size))} recyclingKey={cover} style={StyleSheet.absoluteFill} />
              ) : (
                <Icon name={blank ?? (round ? 'mic_vocal' : 'flame')} size={34} color={theme.accent} />
              )}
              {playCount && (
                <View style={styles.count}>
                  <Icon name="play" size={9} color="#fff" />
                  <Text style={styles.countText}>{playCount}</Text>
                </View>
              )}
            </View>
            {mark}
          </View>
          <Text numberOfLines={round ? 1 : 2} style={[styles.tileTitle, round && styles.centered, { color: theme.foreground, height: evenTitle ? 34 : undefined }]}>
            {title}
          </Text>
          {!!detail && (
            <Text numberOfLines={1} style={[styles.tileDetail, round && styles.centered, { color: theme.muted }]}>
              {detail}
            </Text>
          )}
        </Animated.View>
      )}
    </Pressable>
  );
});

const styles = StyleSheet.create({
  card: { height: 62, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16 },
  cardBody: { flex: 1 },
  cardTitle: { fontSize: 16 },
  cardDetail: { flexShrink: 1, fontSize: 13 },
  line: { flexDirection: 'row', alignItems: 'center', gap: 5 },
  pair: { flexDirection: 'row', gap: 12, paddingHorizontal: 16, paddingBottom: 14 },
  tile: { gap: 6 },
  stack: { alignItems: 'center', gap: 2, marginBottom: -4 },
  sheet: { height: 4, borderTopLeftRadius: 4, borderTopRightRadius: 4 },
  round: { alignSelf: 'center' },
  centered: { textAlign: 'center' },
  tileCover: { overflow: 'hidden', alignItems: 'center', justifyContent: 'center' },
  tileTitle: { fontSize: 13, lineHeight: 17 },
  tileDetail: { fontSize: 12, marginTop: -3 },
  brand: {
    position: 'absolute',
    top: 5,
    left: 5,
    width: 22,
    height: 22,
    borderRadius: 11,
    alignItems: 'center',
    justifyContent: 'center',
    backgroundColor: '#00000073',
  },
  count: {
    position: 'absolute',
    top: 5,
    right: 5,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 3,
    borderRadius: 9,
    paddingHorizontal: 7,
    paddingVertical: 2,
    backgroundColor: '#00000073',
  },
  countText: { color: '#fff', fontSize: 11, lineHeight: 14 },
});
