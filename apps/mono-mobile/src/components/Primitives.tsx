import { Image, type ImageStyle } from 'expo-image';
import { memo, useMemo, type ReactNode } from 'react';
import { Pressable, StyleSheet, Text, TextInput, View, type StyleProp, type TextInputProps, type ViewStyle } from 'react-native';
import Animated, { useAnimatedStyle, useSharedValue, withSpring, withTiming } from 'react-native-reanimated';
import { formatUserError, t } from '../i18n';
import { coverAt, openSignIn, openVerify } from '../native/module';
import { LIFT, useTheme } from '../theme';
import { tuning } from '../tuning';
import type { Status } from '../types/core';
import { Segment, Spinner, TextButton } from './controls';
import { Icon, type IconName } from './Icon';

export * from './controls';
export * from './Icon';
export { Marquee } from './Marquee';

/** Shrinks under the finger on the UI thread, whatever JavaScript is busy with. */
export function Press({
  onPress,
  label,
  style,
  outer,
  hitSlop,
  depth = tuning.press,
  children,
}: {
  onPress: () => void;
  label?: string;
  style?: StyleProp<ViewStyle>;
  hitSlop?: number;
  /** Its scale under the finger. */
  depth?: number;
  /** Of the place it takes, like `flex`. */
  outer?: ViewStyle;
  children: ReactNode;
}) {
  const scale = useSharedValue(1);
  const motion = useAnimatedStyle(() => ({ transform: [{ scale: scale.get() }] }));
  return (
    <Pressable
      onPress={onPress}
      accessibilityRole="button"
      accessibilityLabel={label}
      style={outer}
      hitSlop={hitSlop}
      onPressIn={() => {
        scale.set(withTiming(depth, { duration: 80 }));
      }}
      onPressOut={() => {
        scale.set(withSpring(1, tuning.release));
      }}
    >
      <Animated.View style={[styles.center, style, motion]}>{children}</Animated.View>
    </Pressable>
  );
}

export function IconButton({
  name,
  label,
  onPress,
  size = 48,
  icon = 20,
  color,
  style,
}: {
  name: IconName;
  label: string;
  onPress: () => void;
  size?: number;
  icon?: number;
  color?: string;
  style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  return (
    <Press onPress={onPress} label={label} style={[{ width: size, height: size, borderRadius: size / 2 }, style]}>
      <Icon name={name} size={icon} color={color ?? theme.foreground} />
    </Press>
  );
}

const FADE_ONCE = { duration: 120, skipOnCacheHit: 'all' as const };

/** How a cover appears: skips transition natively on any memory or disk cache hit. */
export const appearing = (source: string | null) => ({
  source,
  cachePolicy: 'memory-disk' as const,
  transition: FADE_ONCE,
});

export const Cover = memo(function Cover({
  url,
  size,
  radius,
  style,
}: {
  url?: string | null;
  size: number;
  radius: number;
  style?: StyleProp<ImageStyle>;
}) {
  const theme = useTheme();
  const source = coverAt(url ?? null, size);
  const baseStyle = useMemo(
    () => ({ width: size, height: size, borderRadius: radius, backgroundColor: theme.surface }),
    [size, radius, theme.surface],
  );
  return (
    <Image
      source={source}
      cachePolicy="memory-disk"
      transition={size <= 64 ? 0 : FADE_ONCE}
      recyclingKey={url ?? undefined}
      style={style ? [baseStyle, style] : baseStyle}
    />
  );
});

export function MenuRow({
  icon,
  text,
  color,
  onPress,
}: {
  icon: IconName;
  text: string;
  color?: string;
  onPress: () => void;
}) {
  const theme = useTheme();
  return (
    <Segment onPress={onPress}>
      <Icon name={icon} size={21} color={color ?? theme.foreground} />
      <Text numberOfLines={1} style={{ flex: 1, marginLeft: 16, color: color ?? theme.foreground, fontSize: 16 }}>
        {text}
      </Text>
    </Segment>
  );
}

export function Value({ title, value, onPress }: { title: string; value: string; onPress?: () => void }) {
  const theme = useTheme();
  return (
    <Segment onPress={onPress}>
      <Text style={{ flex: 1, color: theme.foreground, fontSize: 16 }}>{title}</Text>
      <Text style={{ color: theme.muted, fontSize: 14 }}>{value}</Text>
    </Segment>
  );
}

/** Something to read: what it is, and below it how it is. */
export function Fact({ title, text }: { title: string; text: string }) {
  const theme = useTheme();
  return (
    <Segment>
      <View style={{ flex: 1 }}>
        <Text style={{ color: theme.muted, fontSize: 13 }}>{title}</Text>
        <Text selectable style={{ color: theme.foreground, fontSize: 15, lineHeight: 21 }}>
          {text}
        </Text>
      </View>
    </Segment>
  );
}

export function SectionTitle({ text }: { text: string }) {
  const theme = useTheme();
  return (
    <View style={styles.sectionTitle}>
      <View style={{ width: 3.5, height: 16, borderRadius: 2, backgroundColor: theme.accent }} />
      <Text style={{ color: theme.foreground, fontSize: 17, fontWeight: '700' }}>{text}</Text>
    </View>
  );
}

export function Hint({
  title,
  detail,
  children,
  style,
}: {
  title: string;
  detail: string;
  children?: ReactNode;
  style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  return (
    <View style={[styles.hint, style]}>
      <Text style={{ color: theme.foreground, fontSize: 18, fontWeight: '600' }}>{title}</Text>
      <Text numberOfLines={5} ellipsizeMode="tail" style={{ color: theme.muted, fontSize: 14, textAlign: 'center', marginBottom: 4 }}>
        {detail}
      </Text>
      {children}
    </View>
  );
}

export function EmptyState({
  icon,
  title,
  detail,
  action,
  style,
}: {
  icon: IconName;
  title: string;
  detail?: string;
  action?: { label: string; onPress: () => void };
  style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  return (
    <View style={[styles.emptyState, style]}>
      <View style={[styles.emptyBadge, { backgroundColor: theme.surface }]}>
        <Icon name={icon} size={24} color={theme.muted} />
      </View>
      <Text style={[styles.emptyTitle, { color: theme.foreground }]}>{title}</Text>
      {!!detail && (
        <Text numberOfLines={3} style={[styles.emptyDetail, { color: theme.muted }]}>
          {detail}
        </Text>
      )}
      {action && <TextButton text={action.label} onPress={action.onPress} />}
    </View>
  );
}

/** A spinner, or what went wrong and how to go on. */
export function Loading({
  status,
  retry,
  provider,
  style,
}: {
  status?: Status;
  retry: () => void;
  provider?: string | null;
  style?: StyleProp<ViewStyle>;
}) {
  if (status?.type !== 'Failed') {
    return (
      <View style={[styles.hint, style]}>
        <Spinner />
      </View>
    );
  }
  return (
    <Hint title={t('load_failed')} detail={formatUserError(status.error)} style={style}>
      <Verify status={status} retry={retry} />
      {provider && <TextButton text={t('sign_in')} onPress={() => openSignIn(provider)} />}
      <TextButton text={t('retry')} onPress={retry} />
    </Hint>
  );
}

/** Opens the platform's own check, then tries again. */
export function Verify({ status, retry }: { status: Status; retry: () => void }) {
  const url = status.type === 'Failed' && status.verifyUrl;
  if (!url) return null;
  return (
    <TextButton
      text={t('verify')}
      onPress={() => {
        openVerify(url)
          .then((done) => {
            if (done) retry();
          })
          .catch((err) => {
            console.warn('verify failed', err);
          });
      }}
    />
  );
}

export function SearchField({
  value,
  onChange,
  hint,
  ...rest
}: { value: string; onChange: (text: string) => void; hint: string } & Omit<TextInputProps, 'value' | 'onChange'>) {
  const theme = useTheme();
  return (
    <View style={[styles.search, { backgroundColor: theme.raised, boxShadow: LIFT }]}>
      <Icon name="search" size={19} color={theme.muted} />
      <TextInput
        style={[styles.input, { color: theme.foreground }]}
        value={value}
        onChangeText={onChange}
        placeholder={hint}
        placeholderTextColor={theme.muted}
        cursorColor={theme.accent}
        selectionColor={`${theme.accent}66`}
        returnKeyType="search"
        {...rest}
      />
      {value !== '' && <IconButton name="close" label={t('clear')} onPress={() => onChange('')} size={46} icon={18} color={theme.muted} />}
    </View>
  );
}

const styles = StyleSheet.create({
  center: { alignItems: 'center', justifyContent: 'center' },
  sectionTitle: { flexDirection: 'row', alignItems: 'center', gap: 8, paddingTop: 6 },
  hint: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 32, gap: 4 },
  emptyState: { alignItems: 'center', justifyContent: 'center', paddingVertical: 48, paddingHorizontal: 32, gap: 8 },
  emptyBadge: { width: 56, height: 56, borderRadius: 28, alignItems: 'center', justifyContent: 'center', marginBottom: 4 },
  emptyTitle: { fontSize: 16, fontWeight: '600', textAlign: 'center' },
  emptyDetail: { fontSize: 13.5, textAlign: 'center' },
  search: { flex: 1, height: 46, borderRadius: 23, flexDirection: 'row', alignItems: 'center', paddingLeft: 14 },
  input: { flex: 1, fontSize: 16, paddingVertical: 0, paddingHorizontal: 10 },
});
