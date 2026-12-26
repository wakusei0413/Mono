import { Image } from 'expo-image';
import { memo } from 'react';
import { Pressable, StyleSheet, Text, useWindowDimensions, View } from 'react-native';
import type { Card } from './core';
import { nav } from './nav';
import { prepare } from './parts';
import { t } from './text';
import { useTheme } from './theme';
import { appearing, Cover, coverAt, Icon, type IconName } from './widgets';

export const dots = (...parts: (string | null | undefined | false | 0)[]) => parts.filter(Boolean).join(' · ');

/** A playlist, album or artist as a list row, with the brand of its platform in a mixed list. */
export const CardRow = memo(function CardRow({ card, brand, onPress }: { card: Card; brand?: IconName; onPress?: (card: Card) => void }) {
  const theme = useTheme();
  const detail = dots(card.trackCount > 0 && t('track_count', card.trackCount), card.subtitle);
  return (
    <Pressable style={styles.card} android_ripple={{ color: `${theme.foreground}1f` }} onPressIn={() => prepare(card.coverUrl, card.route.type === 'Artist')} onPress={() => (onPress ? onPress(card) : nav.open(card.route))}>
      <Cover url={card.coverUrl} size={48} radius={card.route.type === 'Artist' ? 24 : theme.controlRadius} />
      <View style={{ flex: 1 }}>
        <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 16 }}>{card.title}</Text>
        <View style={styles.line}>
          {brand && <Icon name={brand} size={12} color={theme.muted} />}
          {!!detail && <Text numberOfLines={1} style={{ flexShrink: 1, color: theme.muted, fontSize: 13 }}>{detail}</Text>}
        </View>
      </View>
    </Pressable>
  );
});

/** Two covers side by side: one row of a wall of them, so that a list can change between rows and covers. */
export type Pair = { pair: Card[] };
export const paired = (cards: Card[]): Pair[] => cards.flatMap((_, at) => (at % 2 ? [] : [{ pair: cards.slice(at, at + 2) }]));

export const CoverPair = memo(function CoverPair({ pair, brandOf }: Pair & { brandOf?: (card: Card) => IconName | undefined }) {
  const { width } = useWindowDimensions();
  return (
    <View style={{ flexDirection: 'row', gap: 12, paddingHorizontal: 16, paddingBottom: 14 }}>
      {pair.map((card) => (
        <Tile
          key={card.id} width={(width - 32 - 12) / 2} title={card.title} detail={dots(card.trackCount > 0 && t('track_count', card.trackCount), card.subtitle)}
          cover={card.coverUrl} playCount={card.playCount} brand={brandOf?.(card)} onPressIn={() => prepare(card.coverUrl)} onPress={() => nav.open(card.route)}
        />
      ))}
    </View>
  );
// The pairs are made anew each time, the cards in them are not.
}, (a, b) => a.brandOf === b.brandOf && a.pair.length === b.pair.length && a.pair.every((card, at) => card === b.pair[at]));

export function Tile({ title, cover, playCount, brand, detail, width, onPressIn, onPress, onLongPress }: {
  title: string; cover: string | null; playCount?: string | null; /** Marks the platform in a mixed wall. */ brand?: IconName;
  /** A second line; with it the tile is as tall as its text. */ detail?: string; width: number; onPressIn?: () => void; onPress: () => void; onLongPress?: () => void;
}) {
  const theme = useTheme();
  return (
    <Pressable onPressIn={onPressIn} onPress={onPress} onLongPress={onLongPress} style={({ pressed }) => ({ width, gap: 6, opacity: pressed ? 0.7 : 1 })}>
      <View style={{ width, height: width, borderRadius: theme.coverRadius, overflow: 'hidden', backgroundColor: theme.surface, alignItems: 'center', justifyContent: 'center' }}>
        {/* Some charts have no cover of their own. */}
        {cover ? <Image {...appearing(coverAt(cover, width))} recyclingKey={cover} style={StyleSheet.absoluteFill} /> : <Icon name="flame" size={34} color={theme.accent} />}
        {brand && <View style={styles.brand}><Icon name={brand} size={13} color="#fff" /></View>}
        {playCount && (
          <View style={styles.count}>
            <Icon name="play" size={9} color="#fff" />
            <Text style={{ color: '#fff', fontSize: 11, lineHeight: 14 }}>{playCount}</Text>
          </View>
        )}
      </View>
      <Text numberOfLines={2} style={{ color: theme.foreground, fontSize: 13, lineHeight: 17, height: detail === undefined ? 34 : undefined }}>{title}</Text>
      {!!detail && <Text numberOfLines={1} style={{ color: theme.muted, fontSize: 12, marginTop: -3 }}>{detail}</Text>}
    </Pressable>
  );
}

const styles = StyleSheet.create({
  card: { height: 62, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16 },
  line: { flexDirection: 'row', alignItems: 'center', gap: 5 },
  brand: { position: 'absolute', top: 5, left: 5, width: 22, height: 22, borderRadius: 11, alignItems: 'center', justifyContent: 'center', backgroundColor: '#00000073' },
  count: { position: 'absolute', top: 5, right: 5, flexDirection: 'row', alignItems: 'center', gap: 3, borderRadius: 9, paddingHorizontal: 7, paddingVertical: 2, backgroundColor: '#00000073' },
});
