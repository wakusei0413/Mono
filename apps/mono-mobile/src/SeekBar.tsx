import { useEffect, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { GestureDetector, type PanGesture } from 'react-native-gesture-handler';
import { positionOf, useCore, useMotion, type Player } from './core';
import { dots } from './Items';
import { qualityName, showSound, speedLabel } from './Sound';
import { useOwnTouch } from './motion';
import { SeekTrack } from './controls';
import { t } from './text';
import { Icon } from './widgets';

const HEIGHT = 30;

export const time = (ms: number) => {
  const [h, m, s] = [ms / 3600000, (ms / 60000) % 60, (ms / 1000) % 60].map(Math.floor);
  return h ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}` : `${m}:${String(s).padStart(2, '0')}`;
};

/** Material's own slider with its wavy track. It follows the player natively; JavaScript only writes the times. */
export function SeekBar({ player, visible, outer }: { player: Player; visible: boolean; /** What would otherwise take the finger along. */ outer: PanGesture[] }) {
  const settings = useCore('settings');
  const [dragged, setDragged] = useState<number | null>(null);
  const motion = useMotion();
  const position = usePosition(player, visible);
  const own = useOwnTouch(outer);
  return (
    <View>
      <GestureDetector gesture={own}>
        <View style={{ height: HEIGHT }}>
          <SeekTrack style={StyleSheet.absoluteFill} active={visible} motion={motion} label={t('progress')} onDrag={({ nativeEvent: { ms } }) => setDragged(ms)} />
        </View>
      </GestureDetector>
      <View style={styles.labels}>
        <Text style={styles.label}>{time(dragged ?? position)}</Text>
        <Pressable style={styles.middle} hitSlop={8} onPress={showSound}>
          <Icon name="audio_lines" size={14} color="#ffffff99" />
          <Text style={styles.quality} numberOfLines={1}>{dots(qualityName(player.quality ?? settings?.quality), player.substitute, settings?.sound.signal.takeover && t('local_file'), player.speed !== 1 && speedLabel(player.speed))}</Text>
        </Pressable>
        <Text style={[styles.label, styles.end]}>{time(player.durationMs)}</Text>
      </View>
    </View>
  );
}

/** The position for texts; everything that moves reads the clock itself. */
export function usePosition(player: Player, visible: boolean) {
  const [, tick] = useState(0);
  const running = visible && player.state === 'PLAYING';
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(() => tick((n) => n + 1), 250);
    return () => clearInterval(timer);
  }, [running]);
  return positionOf(player, Date.now());
}

const styles = StyleSheet.create({
  labels: { flexDirection: 'row', alignItems: 'center', height: 24 },
  label: { flex: 1, color: '#ffffff99', fontSize: 12, fontVariant: ['tabular-nums'] },
  middle: { flexDirection: 'row', alignItems: 'center', gap: 5, paddingHorizontal: 12, maxWidth: '64%' },
  quality: { flexShrink: 1, color: '#ffffff99', fontSize: 12 },
  end: { textAlign: 'right' },
});
