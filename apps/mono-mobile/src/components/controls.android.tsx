/**
 * What a platform has its own design for looks and moves as it does there: here these are
 * Google's Material 3 Expressive components. iOS gets a file of its own with the same exports
 * and Apple's components, so nothing in this one may be needed anywhere else.
 */
import { useMemo, type ReactNode } from 'react';
import { Pressable, processColor, StyleSheet, Text, View, type StyleProp, type ViewStyle } from 'react-native';
import { t } from '../i18n';
import {
  NativeActions,
  NativeButton,
  NativeConnected,
  NativeNavBar,
  NativePlayButton,
  NativeSnackbar,
  NativeSpinner,
  NativeSwitch,
} from '../native/material';
import Animated, { FadeIn } from 'react-native-reanimated';
import { useTurn } from '../hooks/useArrival';
import { useCoreStore } from '../store/coreStore';
import { LIFT, useTheme } from '../theme';
import { Icon, svgOf, type IconName, type OwnIcon } from './Icon';

export { NativeFaders as Faders, NativeSeekBar as SeekTrack } from '../native/material';

const argb = (color?: string) => (color ? (processColor(color) as number) : undefined);

/** Round while paused, a soft square while playing; the native side follows the player by itself. */
export function PlayButton({
  active,
  size,
  icon,
  color,
  background,
}: {
  active: boolean;
  /** On something that is a pane itself; only iOS makes a difference. */
  bare?: boolean;
  size: number;
  icon: number;
  color: string;
  background: string;
}) {
  return (
    <Alone style={{ width: size, height: size }}>
      <NativePlayButton
        style={StyleSheet.absoluteFill}
        play={svgOf('play')}
        pause={svgOf('pause')}
        label={t(active ? 'pause' : 'play')}
        iconSize={icon}
        tint={argb(color)!}
        fill={argb(background)!}
      />
    </Alone>
  );
}

/** Around a native button: what is behind it does not feel the touch. */
function Alone({ style, children }: { style?: StyleProp<ViewStyle>; children: ReactNode }) {
  return (
    <View style={style} onStartShouldSetResponder={() => true}>
      {children}
    </View>
  );
}

/** A native control that fills its place. On a page that slides in it appears once the page stands. */
function Late({ children }: { children: ReactNode }) {
  const { ready, waited } = useTurn();
  if (!ready) return null;
  if (!waited) return children;
  return (
    <Animated.View entering={FadeIn.duration(140)} style={StyleSheet.absoluteFill}>
      {children}
    </Animated.View>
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
  return (
    <Alone style={[styles.pill, style]}>
      <View style={{ width: 18 }} />
      <Text numberOfLines={1} importantForAccessibility="no" style={styles.measure}>
        {text}
      </Text>
      <Late>
        <NativeButton
          style={StyleSheet.absoluteFill}
          dark={theme.dark}
          kind={filled ? 'Filled' : 'Tonal'}
          text={text}
          icon={svgOf(icon)}
          usable={!disabled}
          tint={argb(color)}
          fill={argb(background)}
          onTap={onPress}
        />
      </Late>
    </Alone>
  );
}

export function TextButton({
  text,
  onPress,
  color,
  disabled,
}: {
  text: string;
  onPress: () => void;
  color?: string;
  disabled?: boolean;
}) {
  const theme = useTheme();
  return (
    <Alone style={styles.textButton}>
      <Text numberOfLines={1} importantForAccessibility="no" style={styles.measure}>
        {text}
      </Text>
      <Late>
        <NativeButton
          style={StyleSheet.absoluteFill}
          dark={theme.dark}
          kind="Text"
          text={text}
          usable={!disabled}
          tint={argb(color)}
          onTap={onPress}
        />
      </Late>
    </Alone>
  );
}

export type Choice<T> = { key: T; label: string; icon?: IconName };

/** A row of connected buttons, of which one is chosen. */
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
  /** Only Apple's menu says something while nothing is selected. */
  none?: string;
  style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  const accounts = useCoreStore((s) => s.accounts);
  const shown = useMemo(
    () => choices.map(({ label, icon }) => ({ label, icon: icon && svgOf(icon, accounts) })),
    [choices, accounts],
  );
  return (
    <Alone style={[styles.connected, style]}>
      {/* Gives the group its width, so that it is right with the first frame. */}
      {!fill &&
        choices.map(({ key, label, icon }) => (
          <Text
            key={String(key)}
            numberOfLines={1}
            importantForAccessibility="no"
            style={[styles.measure, { paddingHorizontal: 15, marginRight: 2 + (icon ? 22 : 0) }]}
          >
            {label}
          </Text>
        ))}
      <Late>
        <NativeConnected
          style={StyleSheet.absoluteFill}
          dark={theme.dark}
          choices={shown}
          selected={choices.findIndex(({ key }) => key === selected)}
          fill={!!fill}
          onChoose={({ nativeEvent: { at } }) => {
            const choice = choices[at];
            if (choice) onSelect(choice.key);
          }}
        />
      </Late>
    </Alone>
  );
}

/** Rows that belong together: hairline gaps between them, round corners around the group. */
export function Segments({ children, style }: { children: ReactNode; style?: StyleProp<ViewStyle> }) {
  return <View style={[styles.segments, style]}>{children}</View>;
}

/** One row of `Segments`. */
export function Segment({ onPress, tint, children }: { onPress?: () => void; tint?: string; children: ReactNode }) {
  const theme = useTheme();
  return (
    <Pressable
      onPress={onPress}
      disabled={!onPress}
      android_ripple={theme.ripple}
      style={[styles.segment, { backgroundColor: theme.surface }]}
    >
      {tint && <View style={[StyleSheet.absoluteFill, { backgroundColor: tint }]} />}
      {children}
    </Pressable>
  );
}

export function Toggle({
  title,
  detail,
  on,
  onChange,
}: {
  title: string;
  detail?: string;
  on: boolean;
  onChange: (on: boolean) => void;
}) {
  const theme = useTheme();
  return (
    <Segment onPress={() => onChange(!on)}>
      <View style={{ flex: 1, marginRight: 12 }}>
        <Text style={{ color: theme.foreground, fontSize: 16 }}>{title}</Text>
        {!!detail && <Text style={{ color: theme.muted, fontSize: 13, marginTop: 1 }}>{detail}</Text>}
      </View>
      <View pointerEvents="none" accessibilityRole="switch" accessibilityState={{ checked: on }}>
        <NativeSwitch style={{ width: 52, height: 32 }} dark={theme.dark} on={on} icon={svgOf('check')} />
      </View>
    </Segment>
  );
}

/** A switch on its own, for rows that do something else when tapped. */
export function Switch({ label, on, disabled, onChange }: { label: string; on: boolean; disabled?: boolean; onChange: (on: boolean) => void }) {
  const theme = useTheme();
  return (
    <Pressable
      onPress={() => onChange(!on)}
      disabled={disabled}
      hitSlop={10}
      accessibilityRole="switch"
      accessibilityLabel={label}
      accessibilityState={{ checked: on, disabled }}
      style={{ opacity: disabled ? 0.4 : 1 }}
    >
      <View pointerEvents="none">
        <NativeSwitch style={{ width: 52, height: 32 }} dark={theme.dark} on={on} icon={svgOf('check')} />
      </View>
    </Pressable>
  );
}

export function Spinner({ size = 32, style }: { size?: number; style?: StyleProp<ViewStyle> }) {
  const dark = useTheme().dark;
  return (
    <View style={[styles.center, style]}>
      <View style={{ width: size * 1.5, height: size * 1.5 }}>
        <Late>
          <NativeSpinner style={StyleSheet.absoluteFill} dark={dark} />
        </Late>
      </View>
    </View>
  );
}

/** Round buttons of a bar; neighbours are joined into one group. */
export function Actions({ items, onPress }: { items: { icon: OwnIcon; label: string }[]; onPress: (at: number) => void }) {
  const theme = useTheme();
  const { ready } = useTurn();
  // By what they say: most callers make the list anew.
  const key = JSON.stringify(items.map(({ icon, label }) => ({ icon, label })));
  const shown = useMemo(
    () => (JSON.parse(key) as { icon: OwnIcon; label: string }[]).map(({ icon, label }) => ({ icon: svgOf(icon), label })),
    [key],
  );
  // Until the page stands: a way back has to be there from the start.
  if (!ready) {
    return (
      <View style={[styles.waiting, { backgroundColor: theme.raised }]}>
        {items.map(({ icon, label }, at) => (
          <Pressable key={label} accessibilityRole="button" accessibilityLabel={label} onPress={() => onPress(at)} style={styles.waitingAction}>
            <Icon name={icon} size={22} color={theme.foreground} />
          </Pressable>
        ))}
      </View>
    );
  }
  return (
    <Alone style={{ width: items.length * 48 + (items.length - 1) * 2, height: 48, borderRadius: 24, boxShadow: LIFT }}>
      <NativeActions
        style={StyleSheet.absoluteFill}
        dark={theme.dark}
        items={shown}
        fill={argb(theme.raised)!}
        tint={argb(theme.foreground)!}
        onTap={({ nativeEvent: { at } }) => onPress(at)}
      />
    </Alone>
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
  const shown = useMemo(
    () => tabs.map(({ icon, filled, label }) => ({ label, icon: svgOf(icon), filled: svgOf(filled) })),
    [tabs],
  );
  return (
    <NativeNavBar
      style={style}
      dark={theme.dark}
      tabs={shown}
      selected={selected}
      onTab={({ nativeEvent: { at } }) => onSelect(at)}
    />
  );
}

export function SnackCard({ text, action, onAction }: { text: string; action?: string; onAction: () => void }) {
  const theme = useTheme();
  return (
    <Alone style={styles.snack}>
      <Text importantForAccessibility="no" style={[styles.measure, { flex: 1, fontWeight: '400', letterSpacing: 0.25, lineHeight: 20 }]}>
        {text}
      </Text>
      {action && (
        <Text importantForAccessibility="no" style={[styles.measure, { paddingHorizontal: 16 }]}>
          {action}
        </Text>
      )}
      <NativeSnackbar style={StyleSheet.absoluteFill} dark={theme.dark} text={text} action={action} onAction={onAction} />
    </Alone>
  );
}

const styles = StyleSheet.create({
  center: { alignItems: 'center', justifyContent: 'center' },
  waiting: { height: 48, borderRadius: 24, flexDirection: 'row', gap: 2, boxShadow: LIFT },
  waitingAction: { width: 48, height: 48, alignItems: 'center', justifyContent: 'center' },
  pill: { height: 40, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 17 },
  /** Takes the room of a native label, which draws the text itself. */
  measure: { opacity: 0, fontSize: 14, fontWeight: '500', letterSpacing: 0.1 },
  textButton: { height: 40, paddingHorizontal: 13, justifyContent: 'center', alignItems: 'center' },
  connected: { height: 40, flexDirection: 'row', alignItems: 'center' },
  segments: { marginHorizontal: 16, gap: 2, borderRadius: 20, overflow: 'hidden' },
  segment: { minHeight: 50, borderRadius: 5, overflow: 'hidden', flexDirection: 'row', alignItems: 'center', paddingHorizontal: 20, paddingVertical: 9 },
  snack: { flexDirection: 'row', alignItems: 'center', minHeight: 48, paddingVertical: 14, paddingLeft: 16, paddingRight: 16 },
});
