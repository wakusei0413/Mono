import { Image } from 'expo-image';
import { useEffect } from 'react';
import { StyleSheet, View, type ViewProps } from 'react-native';
import { ToBePorted } from '../components/ToBePorted';
import { coverAt } from './module';

type Common = ViewProps & { active: boolean };

/** Size of the crystal above the songs of a page. */
export const PAGE_CRYSTAL = 214;

/** The flat cover, until the Rust core draws the crystal here too. */
export function Crystal({
  url,
  round,
  onReady,
  style,
}: Common & {
  url: string | null;
  playing?: boolean;
  page?: boolean;
  upright?: boolean;
  turn?: number;
  round?: boolean;
  heart?: boolean;
  onReady?: () => void;
}) {
  useEffect(() => onReady?.(), [onReady]);
  return (
    <View style={[style, styles.center]}>
      <View style={[styles.cover, { borderRadius: round ? 999 : 12 }]}>
        <Image style={StyleSheet.absoluteFill} source={coverAt(url, 400)} />
      </View>
      <ToBePorted file="CrystalCover.kt" style={StyleSheet.absoluteFill} />
    </View>
  );
}

/** The blurred cover, until the Rust core draws the flowing colors here too. */
export function Backdrop({ url, still, style, pointerEvents }: Common & { url: string | null; still?: boolean }) {
  return (
    <View style={[style, styles.dark]} pointerEvents={pointerEvents}>
      <Image style={[StyleSheet.absoluteFill, { opacity: 0.6 }]} blurRadius={60} source={coverAt(url, 128)} />
      {/* White text lies on it, whatever the cover. */}
      {!still && <View style={[StyleSheet.absoluteFill, styles.shade]} />}
    </View>
  );
}

export { Lyrics } from './Lyrics';

const styles = StyleSheet.create({
  center: { alignItems: 'center', justifyContent: 'center' },
  cover: { width: '76%', height: '76%', overflow: 'hidden' },
  shade: { backgroundColor: '#00000059' },
  dark: { backgroundColor: '#1c1d21', overflow: 'hidden' },
});
