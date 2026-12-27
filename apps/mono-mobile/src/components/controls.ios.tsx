/**
 * The same exports as `controls.android.tsx`, as Apple's own components: SwiftUI's through
 * `@expo/ui`, the system's tab bar through `TabBarView.swift`.
 */
import { Button, Host, HStack, Image, Label, Picker, Rectangle, Slider, Text as SystemText } from '@expo/ui/swift-ui';
import {
  accessibilityLabel,
  buttonBorderShape,
  buttonStyle,
  contentShape,
  controlSize,
  disabled as off,
  fixedSize,
  foregroundStyle,
  frame,
  glassEffect,
  labelsHidden,
  lineLimit,
  pickerStyle,
  shapes,
  tag,
  tint,
} from '@expo/ui/swift-ui/modifiers';
import { requireNativeView } from 'expo';
import { useRef, useState, type ReactNode } from 'react';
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
import { useTheme } from '../theme';
import type { Player } from '../types/core';
import type { IconName, OwnIcon } from './Icon';
import { SYMBOLS } from './symbols';

const useScheme = () => (useTheme().dark ? 'dark' : 'light');

/** A pane of the system's glass behind what it is in. */
export function Glass({ shape = 'capsule', cornerRadius }: { shape?: 'capsule' | 'roundedRectangle'; cornerRadius?: number }) {
  return (
    <Host style={StyleSheet.absoluteFill} pointerEvents="none" colorScheme={useScheme()}>
      <Rectangle modifiers={[foregroundStyle('#00000000'), glassEffect({ glass: { variant: 'regular' }, shape, cornerRadius })]} />
    </Host>
  );
}

/** Rows that belong together, like an inset group of a system list. */
export function Segments({ children, style }: { children: ReactNode; style?: StyleProp<ViewStyle> }) {
  return <View style={[styles.segments, style]}>{children}</View>;
}

/** One row of `Segments`. */
export function Segment({ onPress, tint: over, children }: { onPress?: () => void; tint?: string; children: ReactNode }) {
  const theme = useTheme();
  return (
    <Pressable onPress={onPress} disabled={!onPress} style={[styles.segment, { backgroundColor: theme.surface }]}>
      {({ pressed }) => (
        <>
          {(over || pressed) && <View style={[StyleSheet.absoluteFill, { backgroundColor: pressed ? theme.hairline : over }]} />}
          {children}
        </>
      )}
    </Pressable>
  );
}

/** `bare`: on something that is of glass itself. */
export function PlayButton({ active, bare, size, icon, color, background }: { active: boolean; bare?: boolean; size: number; icon: number; color: string; background: string }) {
  return (
    <Host style={{ width: size, height: size }} colorScheme={useScheme()}>
      <Button
        onPress={() => core.togglePlay()}
        modifiers={[buttonStyle('plain'), accessibilityLabel(t(active ? 'pause' : 'play'))]}
      >
        <Image
          systemName={active ? 'pause.fill' : 'play.fill'}
          size={icon * 0.8}
          color={color}
          modifiers={[
            frame({ width: size, height: size }),
            contentShape(shapes.circle()),
            ...(bare ? [] : [glassEffect({ glass: { variant: 'regular', interactive: true, tint: background }, shape: 'circle' })]),
          ]}
        />
      </Button>
    </Host>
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
  const wide = StyleSheet.flatten(style)?.flex !== undefined;
  return (
    <Host style={style} matchContents={wide ? { vertical: true } : true} colorScheme={useScheme()}>
      <Button
        onPress={onPress}
        modifiers={[
          buttonStyle(filled ? 'glassProminent' : 'glass'),
          buttonBorderShape('capsule'),
          controlSize('large'),
          tint(filled ? (background ?? theme.accent) : theme.accent),
          off(!!disabled),
        ]}
      >
        <Label
          title={text}
          systemImage={SYMBOLS[icon]}
          modifiers={[lineLimit(1), foregroundStyle(color ?? (filled ? theme.onAccent : theme.foreground)), ...(wide ? [frame({ maxWidth: Infinity })] : [])]}
        />
      </Button>
    </Host>
  );
}

export function TextButton({ text, onPress, color, disabled }: { text: string; onPress: () => void; color?: string; disabled?: boolean }) {
  const theme = useTheme();
  return (
    <Host matchContents style={styles.textButton} colorScheme={useScheme()}>
      <Button label={text} onPress={onPress} modifiers={[buttonStyle('borderless'), tint(color ?? theme.accent), lineLimit(1), off(!!disabled)]} />
    </Host>
  );
}

export type Choice<T> = { key: T; label: string; icon?: IconName };

/** More than these don't fit beside each other; they become a menu. */
const MOST_SEGMENTS = 5;

/** One of several: segments, or a menu when there are many. */
export function Connected<T>({
  choices,
  selected,
  onSelect,
  fill,
  none = '–',
  style,
}: {
  choices: Choice<T>[];
  selected: T;
  onSelect: (key: T) => void;
  /** All share the width equally. */
  fill?: boolean;
  /** What a menu says while nothing is selected. */
  none?: string;
  style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  const at = choices.findIndex(({ key }) => key === selected);
  const many = choices.length > MOST_SEGMENTS;
  return (
    <Host style={[fill && styles.segmentsWide, style]} matchContents={fill ? { vertical: true } : true} colorScheme={useScheme()}>
      <Picker
        selection={at}
        onSelectionChange={(to) => {
          const choice = choices[Number(to)];
          if (choice) onSelect(choice.key);
        }}
        modifiers={[pickerStyle(many ? 'menu' : 'segmented'), labelsHidden(), controlSize('large'), tint(theme.accent), ...(fill ? [] : [fixedSize()])]}
      >
        {many && at < 0 && <SystemText modifiers={[tag(-1)]}>{none}</SystemText>}
        {choices.map(({ key, label }, index) => (
          <SystemText key={String(key)} modifiers={[tag(index)]}>
            {label}
          </SystemText>
        ))}
      </Picker>
    </Host>
  );
}

export function Toggle({ title, detail, on, onChange }: { title: string; detail?: string; on: boolean; onChange: (on: boolean) => void }) {
  const theme = useTheme();
  return (
    <Segment>
      <View style={{ flex: 1, marginRight: 12 }}>
        <Text style={{ color: theme.foreground, fontSize: 17 }}>{title}</Text>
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

/** Size of a button in a bar. */
const BAR_BUTTON = 44;

/** Buttons of a bar, which share a pane of glass. */
export function Actions({ items, onPress }: { items: { icon: OwnIcon; label: string }[]; onPress: (at: number) => void }) {
  const theme = useTheme();
  return (
    <Host style={{ width: BAR_BUTTON * items.length, height: BAR_BUTTON }} colorScheme={useScheme()}>
      <HStack spacing={0} modifiers={[glassEffect({ glass: { variant: 'regular', interactive: true }, shape: 'capsule' })]}>
        {items.map(({ icon, label }, at) => (
          <Button key={label} onPress={() => onPress(at)} modifiers={[buttonStyle('plain'), accessibilityLabel(label)]}>
            <Image
              systemName={SYMBOLS[icon]}
              size={19}
              color={theme.foreground}
              modifiers={[frame({ width: BAR_BUTTON, height: BAR_BUTTON }), contentShape(shapes.rectangle())]}
            />
          </Button>
        ))}
      </HStack>
    </Host>
  );
}

const TabBar = requireNativeView<
  ViewProps & {
    tabs: { symbol: string; chosen: string; label: string }[];
    selected: number;
    tint: string;
    dark: boolean;
    onSelect: (e: { nativeEvent: { at: number } }) => void;
  }
>('Mono', 'TabBarView');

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
    <TabBar
      style={style}
      tabs={tabs.map(({ icon, filled, label }) => ({ symbol: SYMBOLS[icon], chosen: SYMBOLS[filled], label }))}
      selected={selected}
      tint={theme.accent}
      dark={theme.dark}
      onSelect={({ nativeEvent: { at } }) => onSelect(at)}
    />
  );
}

/** Apple has no such component; this is its glass with a text and a button. */
export function SnackCard({ text, action, onAction }: { text: string; action?: string; onAction: () => void }) {
  const theme = useTheme();
  return (
    <View style={styles.snack}>
      <Glass shape="roundedRectangle" cornerRadius={24} />
      <Text style={{ flex: 1, fontSize: 15, lineHeight: 20, color: theme.foreground }}>{text}</Text>
      {action && <TextButton text={action} onPress={onAction} />}
    </View>
  );
}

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
  const [dragged, setDragged] = useState<number | null>(null);
  const last = useRef<number | null>(null);
  const most = Math.max(1, player.durationMs);
  return (
    <Host style={style} colorScheme="dark">
      <Slider
        min={0}
        max={most}
        value={Math.min(most, dragged ?? now)}
        onValueChange={(ms) => {
          last.current = ms;
          setDragged(ms);
          onDrag({ nativeEvent: { ms } });
        }}
        onEditingChanged={(editing) => {
          if (editing) return;
          if (last.current !== null) core.seek(Math.round(last.current));
          last.current = null;
          setDragged(null);
          onDrag({ nativeEvent: { ms: null } });
        }}
        modifiers={[MIDDLE, tint('#ffffff'), accessibilityLabel(label)]}
      />
    </Host>
  );
}

/** A slider is lower than its place, and would stand at the top of it. */
const MIDDLE = frame({ maxWidth: Infinity, maxHeight: Infinity });

/** Of the equalizer's bands, like `MAX_GAIN_DB` in the core. */
const MOST_DB = 12;
/** Room of a slider across its track. */
const ACROSS = 44;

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

/** Apple's slider only lies; a standing one is turned. */
function Fader({ vertical, db, label, onChange }: { vertical: boolean; db: number; label: string; onChange: (db: number) => void }) {
  const theme = useTheme();
  const scheme = useScheme();
  const [{ width, height }, setSize] = useState({ width: 0, height: 0 });
  const place: ViewStyle = vertical
    ? { position: 'absolute', width: height, height: ACROSS, left: (width - height) / 2, top: (height - ACROSS) / 2, transform: [{ rotate: '-90deg' }] }
    : { width: '100%', height: ACROSS };
  return (
    <View style={{ flex: 1, justifyContent: 'center' }} onLayout={({ nativeEvent: { layout } }) => setSize({ width: layout.width, height: layout.height })}>
      {height > 0 && (
        <Host style={place} colorScheme={scheme}>
          <Slider min={-MOST_DB} max={MOST_DB} step={0.5} value={db} onValueChange={onChange} modifiers={[MIDDLE, tint(theme.accent), accessibilityLabel(label)]} />
        </Host>
      )}
    </View>
  );
}

const styles = StyleSheet.create({
  center: { alignItems: 'center', justifyContent: 'center' },
  segmentsWide: { maxWidth: 560 },
  segments: { marginHorizontal: 16, gap: StyleSheet.hairlineWidth, borderRadius: 26, borderCurve: 'continuous', overflow: 'hidden' },
  segment: { minHeight: 52, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 20, paddingVertical: 9 },
  textButton: { marginHorizontal: 12, marginVertical: 8 },
  snack: { flexDirection: 'row', alignItems: 'center', minHeight: 48, paddingVertical: 10, paddingHorizontal: 18 },
});
