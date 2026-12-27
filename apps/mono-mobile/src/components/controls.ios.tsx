/**
 * The same exports as `controls.android.tsx`. Where React Native has Apple's own component it is
 * that one (`Switch`, `ActivityIndicator`); the rest are plain stand-ins for SwiftUI to replace.
 */
import { useState } from 'react';
import {
  ActivityIndicator,
  Pressable,
  StyleSheet,
  Switch as SystemSwitch,
  Text,
  View,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from 'react-native';
import { t } from '../i18n';
import { usePosition } from '../hooks/usePosition';
import { core, useCoreStore } from '../store/coreStore';
import { LIFT, useTheme } from '../theme';
import type { Player } from '../types/core';
import { Icon, type IconName, type OwnIcon } from './Icon';
import { Segment } from './Segments';

export * from './Segments';

const pressed = (style: StyleProp<ViewStyle>) => ({ pressed: down }: { pressed: boolean }) => [style, down && { opacity: 0.6 }];

export function PlayButton({ active, size, icon, color, background }: { active: boolean; size: number; icon: number; color: string; background: string }) {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={t(active ? 'pause' : 'play')}
      onPress={() => core.togglePlay()}
      style={pressed([styles.center, { width: size, height: size, borderRadius: size / 2, backgroundColor: background }])}
    >
      <Icon name={active ? 'pause' : 'play'} size={icon} color={color} />
    </Pressable>
  );
}

export function PillButton({
  icon,
  text,
  filled,
  disabled,
  color,
  background,
  style,
  onPress,
}: {
  icon: OwnIcon;
  text: string;
  filled?: boolean;
  disabled?: boolean;
  /** Instead of the theme's. */
  color?: string;
  background?: string;
  style?: StyleProp<ViewStyle>;
  onPress: () => void;
}) {
  const theme = useTheme();
  const tint = color ?? (filled ? theme.onAccent : theme.foreground);
  const fill = background ?? (filled ? theme.accent : theme.surface);
  return (
    <Pressable accessibilityRole="button" disabled={disabled} onPress={onPress} style={pressed([styles.pill, { backgroundColor: fill }, disabled && styles.off, style])}>
      <Icon name={icon} size={18} color={tint} />
      <Text numberOfLines={1} style={[styles.label, { color: tint }]}>
        {text}
      </Text>
    </Pressable>
  );
}

export function TextButton({ text, onPress, color, disabled }: { text: string; onPress: () => void; color?: string; disabled?: boolean }) {
  const theme = useTheme();
  return (
    <Pressable accessibilityRole="button" disabled={disabled} onPress={onPress} style={pressed([styles.textButton, disabled && styles.off])}>
      <Text numberOfLines={1} style={[styles.label, { color: color ?? theme.accent }]}>
        {text}
      </Text>
    </Pressable>
  );
}

export type Choice<T> = { key: T; label: string; icon?: IconName };

/** A row of buttons, of which one is chosen. */
export function Connected<T>({
  choices,
  selected,
  onSelect,
  fill,
  style,
}: {
  choices: Choice<T>[];
  selected: T;
  onSelect: (key: T) => void;
  /** All share the width equally. */
  fill?: boolean;
  style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  return (
    <View style={[styles.connected, { backgroundColor: theme.surface }, style]}>
      {choices.map(({ key, label, icon }) => {
        const on = key === selected;
        const tint = on ? theme.onChosen : theme.foreground;
        return (
          <Pressable
            key={String(key)}
            accessibilityRole="button"
            accessibilityState={{ selected: on }}
            onPress={() => onSelect(key)}
            style={[styles.choice, fill && { flex: 1 }, on && { backgroundColor: theme.chosen }]}
          >
            {icon && <Icon name={icon} size={16} color={tint} />}
            <Text numberOfLines={1} style={[styles.label, { color: tint }]}>
              {label}
            </Text>
          </Pressable>
        );
      })}
    </View>
  );
}

export function Toggle({ title, detail, on, onChange }: { title: string; detail?: string; on: boolean; onChange: (on: boolean) => void }) {
  const theme = useTheme();
  return (
    <Segment>
      <View style={{ flex: 1, marginRight: 12 }}>
        <Text style={{ color: theme.foreground, fontSize: 16 }}>{title}</Text>
        {!!detail && <Text style={{ color: theme.muted, fontSize: 13, marginTop: 1 }}>{detail}</Text>}
      </View>
      <SystemSwitch accessibilityLabel={title} value={on} onValueChange={onChange} />
    </Segment>
  );
}

/** A switch on its own, for rows that do something else when tapped. */
export function Switch({ label, on, disabled, onChange }: { label: string; on: boolean; disabled?: boolean; onChange: (on: boolean) => void }) {
  return <SystemSwitch accessibilityLabel={label} value={on} disabled={disabled} onValueChange={onChange} />;
}

export function Spinner({ size = 32, style }: { size?: number; style?: StyleProp<ViewStyle> }) {
  return (
    <View style={[styles.center, style]}>
      <View style={[styles.center, { width: size * 1.5, height: size * 1.5 }]}>
        <ActivityIndicator size={size > 24 ? 'large' : 'small'} />
      </View>
    </View>
  );
}

/** Round buttons of a bar. */
export function Actions({ items, onPress }: { items: { icon: OwnIcon; label: string }[]; onPress: (at: number) => void }) {
  const theme = useTheme();
  return (
    <View style={[styles.actions, { backgroundColor: theme.raised }]}>
      {items.map(({ icon, label }, at) => (
        <Pressable key={label} accessibilityRole="button" accessibilityLabel={label} onPress={() => onPress(at)} style={pressed([styles.center, styles.action])}>
          <Icon name={icon} size={22} color={theme.foreground} />
        </Pressable>
      ))}
    </View>
  );
}

/** Icons only; the current one is filled. */
export function NavBar({
  tabs,
  selected,
  onSelect,
  style,
}: {
  tabs: { icon: OwnIcon; filled: OwnIcon; label: string }[];
  selected: number;
  onSelect: (at: number) => void;
  style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  return (
    <View style={[{ flexDirection: 'row' }, style]}>
      {tabs.map(({ icon, filled, label }, at) => (
        <Pressable
          key={label}
          accessibilityRole="tab"
          accessibilityLabel={label}
          accessibilityState={{ selected: at === selected }}
          onPress={() => onSelect(at)}
          style={[styles.center, { flex: 1 }]}
        >
          <Icon name={at === selected ? filled : icon} size={25} color={at === selected ? theme.accent : theme.muted} />
        </Pressable>
      ))}
    </View>
  );
}

export function SnackCard({ text, action, onAction }: { text: string; action?: string; onAction: () => void }) {
  const theme = useTheme();
  return (
    <View style={[styles.snack, { backgroundColor: theme.foreground }]}>
      <Text style={{ flex: 1, fontSize: 14, lineHeight: 20, color: theme.canvas }}>{text}</Text>
      {action && <TextButton text={action} onPress={onAction} />}
    </View>
  );
}

/** Where a finger is along something `length` long, from 0 to 1. */
const along = (at: number, length: number) => (length > 0 ? Math.min(1, Math.max(0, at / length)) : 0);

export function SeekTrack({
  active,
  label,
  onDrag,
  style,
}: ViewProps & { active: boolean; motion: boolean; label: string; onDrag: (e: { nativeEvent: { ms: number | null } }) => void }) {
  const player = useCoreStore((s) => s.player);
  return player ? <Seek player={player} active={active} label={label} onDrag={onDrag} style={style} /> : null;
}

function Seek({
  player,
  active,
  label,
  onDrag,
  style,
}: {
  player: Player;
  active: boolean;
  label: string;
  onDrag: (e: { nativeEvent: { ms: number | null } }) => void;
  style?: StyleProp<ViewStyle>;
}) {
  const now = usePosition(player, active);
  const [width, setWidth] = useState(0);
  const [dragged, setDragged] = useState<number | null>(null);
  const move = (x: number) => {
    const ms = along(x, width) * player.durationMs;
    setDragged(ms);
    onDrag({ nativeEvent: { ms } });
  };
  const end = (x: number | null) => {
    if (x !== null) core.seek(Math.round(along(x, width) * player.durationMs));
    setDragged(null);
    onDrag({ nativeEvent: { ms: null } });
  };
  const part = along(dragged ?? now, player.durationMs);
  return (
    <View
      style={[{ justifyContent: 'center' }, style]}
      accessibilityRole="adjustable"
      accessibilityLabel={label}
      onLayout={(e) => setWidth(e.nativeEvent.layout.width)}
      onStartShouldSetResponder={() => true}
      onResponderTerminationRequest={() => false}
      onResponderGrant={(e) => move(e.nativeEvent.locationX)}
      onResponderMove={(e) => move(e.nativeEvent.locationX)}
      onResponderRelease={(e) => end(e.nativeEvent.locationX)}
      onResponderTerminate={() => end(null)}
    >
      <View pointerEvents="none" style={[styles.track, dragged !== null && { height: 9, borderRadius: 5 }]}>
        <View style={{ width: `${part * 100}%`, height: '100%', backgroundColor: '#fff' }} />
      </View>
    </View>
  );
}

/** Of the equalizer's bands, like the ones in the core. */
const MOST_DB = 12;

export function Faders({
  vertical = false,
  values,
  labels,
  onGain,
  style,
}: ViewProps & {
  dark: boolean;
  vertical?: boolean;
  values: number[];
  labels: string[];
  onGain: (e: { nativeEvent: { at: number; db: number } }) => void;
}) {
  return (
    <View style={[{ flexDirection: vertical ? 'row' : 'column' }, style]}>
      {values.map((db, at) => (
        <Fader key={at} vertical={vertical} db={db} label={labels[at] ?? ''} onChange={(to) => onGain({ nativeEvent: { at, db: to } })} />
      ))}
    </View>
  );
}

function Fader({ vertical, db, label, onChange }: { vertical: boolean; db: number; label: string; onChange: (db: number) => void }) {
  const theme = useTheme();
  const [length, setLength] = useState(0);
  const move = ({ nativeEvent: { locationX, locationY } }: { nativeEvent: { locationX: number; locationY: number } }) => {
    const part = vertical ? 1 - along(locationY, length) : along(locationX, length);
    onChange(Math.round((part * 2 - 1) * MOST_DB * 2) / 2);
  };
  const part = `${along(db + MOST_DB, MOST_DB * 2) * 100}%` as const;
  return (
    <View
      style={[styles.center, { flex: 1 }]}
      accessibilityRole="adjustable"
      accessibilityLabel={label}
      onLayout={({ nativeEvent: { layout } }) => setLength(vertical ? layout.height : layout.width)}
      onStartShouldSetResponder={() => true}
      onResponderTerminationRequest={() => false}
      onResponderGrant={move}
      onResponderMove={move}
    >
      <View
        pointerEvents="none"
        style={[styles.fader, { backgroundColor: theme.border }, vertical ? { width: 6, height: '100%', justifyContent: 'flex-end' } : { height: 6, width: '100%' }]}
      >
        <View style={[{ backgroundColor: theme.accent }, vertical ? { width: '100%', height: part } : { height: '100%', width: part }]} />
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  center: { alignItems: 'center', justifyContent: 'center' },
  off: { opacity: 0.4 },
  label: { fontSize: 14, fontWeight: '500' },
  pill: { height: 40, borderRadius: 20, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 17 },
  textButton: { height: 40, paddingHorizontal: 13, justifyContent: 'center', alignItems: 'center' },
  connected: { height: 40, borderRadius: 20, overflow: 'hidden', flexDirection: 'row' },
  choice: { height: 40, borderRadius: 20, paddingHorizontal: 15, flexDirection: 'row', gap: 6, alignItems: 'center', justifyContent: 'center' },
  actions: { height: 48, borderRadius: 24, flexDirection: 'row', gap: 2, boxShadow: LIFT },
  action: { width: 48, height: 48 },
  snack: { flexDirection: 'row', alignItems: 'center', minHeight: 48, borderRadius: 14, paddingVertical: 8, paddingHorizontal: 16 },
  track: { height: 5, borderRadius: 3, overflow: 'hidden', backgroundColor: '#ffffff40' },
  fader: { borderRadius: 3, overflow: 'hidden' },
});
