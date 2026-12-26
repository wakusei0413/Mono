import { Image } from 'expo-image';
import { useEffect, useState, type ReactNode } from 'react';
import { Keyboard, PixelRatio, Pressable, RefreshControl, StyleSheet, Text, TextInput, View, type StyleProp, type TextInputProps, type TextStyle, type ViewStyle } from 'react-native';
import Animated, { useAnimatedStyle, useSharedValue, withSpring, withTiming } from 'react-native-reanimated';
import { call, native, type Status } from './core';
import { Segment, Spinner, TextButton } from './controls';
import { Icon, type IconName } from './Icon';
import { t } from './text';
import { LIFT, useTheme } from './theme';
import { tuning } from './tuning';

export * from './controls';
export * from './Icon';

/** Shrinks under the finger on the UI thread, whatever JavaScript is busy with. */
export function Press({ onPress, label, style, outer, children }: {
  onPress: () => void; label?: string; style?: StyleProp<ViewStyle>; /** Of the place it takes, like `flex`. */ outer?: ViewStyle; children: ReactNode;
}) {
  const scale = useSharedValue(1);
  const motion = useAnimatedStyle(() => ({ transform: [{ scale: scale.value }] }));
  return (
    <Pressable
      onPress={onPress} accessibilityRole="button" accessibilityLabel={label} style={outer}
      onPressIn={() => { scale.value = withTiming(tuning.press, { duration: 80 }); }}
      onPressOut={() => { scale.value = withSpring(1, { mass: 1, stiffness: 420, damping: 18 }); }}
    >
      <Animated.View style={[styles.center, style, motion]}>{children}</Animated.View>
    </Pressable>
  );
}

export function IconButton({ name, label, onPress, size = 48, icon = 20, color, style }: {
  name: IconName; label: string; onPress: () => void; size?: number; icon?: number; color?: string; style?: StyleProp<ViewStyle>;
}) {
  const theme = useTheme();
  return (
    <Press onPress={onPress} label={label} style={[{ width: size, height: size, borderRadius: size / 2 }, style]}>
      <Icon name={name} size={icon} color={color ?? theme.foreground} />
    </Press>
  );
}

/** A cover from the platform's image server in the size that is needed. */
export const coverAt = (url: string | null, size: number) =>
  url ? native.coverUrl(url, PixelRatio.getPixelSizeForLayoutSize(size)) : null;

const loaded = new Set<string>();
/** How a cover appears: it fades in once, and is simply there whenever it is shown again. */
export const appearing = (source: string | null) => ({
  source, cachePolicy: 'memory-disk' as const, transition: source && loaded.has(source) ? 0 : 120, onLoad: () => { if (source) loaded.add(source); },
});

export function Cover({ url, size, radius, style }: { url?: string | null; size: number; radius: number; style?: object }) {
  const theme = useTheme();
  return <Image {...appearing(coverAt(url ?? null, size))} recyclingKey={url} style={[{ width: size, height: size, borderRadius: radius, backgroundColor: theme.surface }, style]} />;
}

export function MenuRow({ icon, text, color, onPress }: { icon: IconName; text: string; color?: string; onPress: () => void }) {
  const theme = useTheme();
  return (
    <Segment onPress={onPress}>
      <Icon name={icon} size={21} color={color ?? theme.foreground} />
      <Text numberOfLines={1} style={{ flex: 1, marginLeft: 16, color: color ?? theme.foreground, fontSize: 16 }}>{text}</Text>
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
        <Text selectable style={{ color: theme.foreground, fontSize: 15, lineHeight: 21 }}>{text}</Text>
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

export function Hint({ title, detail, children, style }: { title: string; detail: string; children?: ReactNode; style?: StyleProp<ViewStyle> }) {
  const theme = useTheme();
  return (
    <View style={[styles.hint, style]}>
      <Text style={{ color: theme.foreground, fontSize: 18, fontWeight: '600' }}>{title}</Text>
      <Text style={{ color: theme.muted, fontSize: 14, textAlign: 'center', marginBottom: 4 }}>{detail}</Text>
      {children}
    </View>
  );
}

/** A spinner, or what went wrong and how to go on. */
export function Loading({ status, retry, provider, style }: { status?: Status; retry: () => void; provider?: string | null; style?: StyleProp<ViewStyle> }) {
  if (status?.type !== 'Failed') return <View style={[styles.hint, style]}><Spinner /></View>;
  return (
    <Hint title={t('load_failed')} detail={status.error} style={style}>
      <Verify status={status} retry={retry} />
      {provider && <TextButton text={t('sign_in')} onPress={() => native.signIn(provider)} />}
      <TextButton text={t('retry')} onPress={retry} />
    </Hint>
  );
}

/** Opens the platform's own check, then tries again. */
export function Verify({ status, retry }: { status: Status; retry: () => void }) {
  const url = status.type === 'Failed' && status.verifyUrl;
  return url ? <TextButton text={t('verify')} onPress={() => native.verify(url).then((done) => { if (done) retry(); })} /> : null;
}

/** Pull down to load the current page again. */
export function useRefresh(offset: number) {
  const theme = useTheme();
  const [refreshing, setRefreshing] = useState(false);
  // The pages that reload in the background do not tell when they are done.
  useEffect(() => {
    if (!refreshing) return;
    const timer = setTimeout(() => setRefreshing(false), 900);
    return () => clearTimeout(timer);
  }, [refreshing]);
  return (
    <RefreshControl
      refreshing={refreshing} progressViewOffset={offset} colors={[theme.accent]} progressBackgroundColor={theme.elevated}
      onRefresh={() => { setRefreshing(true); call('refresh'); }}
    />
  );
}

export function SearchField({ value, onChange, hint, ...rest }: { value: string; onChange: (text: string) => void; hint: string } & Omit<TextInputProps, 'value' | 'onChange'>) {
  const theme = useTheme();
  return (
    <View style={[styles.search, { backgroundColor: theme.raised, boxShadow: LIFT }]}>
      <Icon name="search" size={19} color={theme.muted} />
      <TextInput
        style={[styles.input, { color: theme.foreground }]} value={value} onChangeText={onChange} placeholder={hint} placeholderTextColor={theme.muted}
        cursorColor={theme.accent} selectionColor={`${theme.accent}66`} returnKeyType="search" {...rest}
      />
      {value !== '' && <IconButton name="close" label={t('clear')} onPress={() => onChange('')} size={46} icon={18} color={theme.muted} />}
    </View>
  );
}

/** A long text glides past instead of being cut off. */
export function Marquee({ text, style, running }: { text: string; style: StyleProp<TextStyle>; running: boolean }) {
  const [room, setRoom] = useState(0);
  const [width, setWidth] = useState(0);
  const x = useSharedValue(0);
  const span = width + 48;
  const long = room > 0 && width > room + 1;
  useEffect(() => {
    x.value = 0;
    if (!long || !running) return;
    let going = true;
    const round = () => {
      if (!going) return;
      x.value = 0;
      x.value = withTiming(-span, { duration: span * 28, easing: (n) => { 'worklet'; return n; } });
    };
    const first = setTimeout(round, 1500);
    const again = setInterval(round, span * 28 + 2500);
    return () => { going = false; clearTimeout(first); clearInterval(again); };
  }, [long, running, span, text, x]);
  const slide = useAnimatedStyle(() => ({ transform: [{ translateX: x.value }] }));
  return (
    <View style={{ overflow: 'hidden' }} onLayout={(e) => setRoom(e.nativeEvent.layout.width)}>
      {/* Wide enough that the text is never wrapped or cut while it is measured. */}
      <Animated.View style={[{ flexDirection: 'row', width: 4000 }, slide]}>
        <Text numberOfLines={1} style={style} onLayout={(e) => setWidth(e.nativeEvent.layout.width)}>{text}</Text>
        {long && <Text numberOfLines={1} style={[style, { marginLeft: 48 }]}>{text}</Text>}
      </Animated.View>
    </View>
  );
}

export function useKeyboard() {
  const [height, setHeight] = useState(0);
  useEffect(() => {
    const show = Keyboard.addListener('keyboardDidShow', (e) => setHeight(e.endCoordinates.height));
    const hide = Keyboard.addListener('keyboardDidHide', () => setHeight(0));
    return () => { show.remove(); hide.remove(); };
  }, []);
  return height;
}

const styles = StyleSheet.create({
  center: { alignItems: 'center', justifyContent: 'center' },
  sectionTitle: { flexDirection: 'row', alignItems: 'center', gap: 8, paddingTop: 6 },
  hint: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 32, gap: 4 },
  search: { flex: 1, height: 46, borderRadius: 23, flexDirection: 'row', alignItems: 'center', paddingLeft: 14 },
  input: { flex: 1, fontSize: 16, paddingVertical: 0, paddingHorizontal: 10 },
});
