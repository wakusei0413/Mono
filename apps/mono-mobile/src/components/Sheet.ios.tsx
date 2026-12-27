/**
 * The same exports as `Sheet.android.tsx`, as Apple's own sheets, menus and dialogs. The system
 * presents one thing at a time, so what is asked for while another one leaves waits for it.
 */
import { BottomSheet, Button, Group, Host, Menu as SystemMenu, Rectangle, RNHostView, Section } from '@expo/ui/swift-ui';
import { accessibilityLabel, contentShape, foregroundStyle, presentationBackground, presentationDetents, presentationDragIndicator, shapes } from '@expo/ui/swift-ui/modifiers';
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react';
import { ActionSheetIOS, Alert, ScrollView, StyleSheet, Text, useWindowDimensions, View, type StyleProp, type ViewStyle } from 'react-native';
import { GestureHandlerRootView, useNativeGesture, type NativeGesture, type PanGesture } from 'react-native-gesture-handler';
import { useSharedValue } from 'react-native-reanimated';
import { t } from '../i18n';
import { useTheme } from '../theme';
import { Actions } from './controls';
import type { OwnIcon } from './Icon';
import { SYMBOLS } from './symbols';

let leaving = 0;
let waiting: (() => void)[] = [];

function whenFree(run: () => void) {
  if (leaving > 0) waiting.push(run);
  else run();
}

function left() {
  leaving -= 1;
  if (leaving > 0) return;
  const all = waiting;
  waiting = [];
  for (const run of all) run();
}

/** How long a menu takes to leave after a tap in it (ms). */
const MENU_LEAVES = 400;

const CloseContext = createContext<(() => void) | null>(null);

/** Slides the sheet away that this is in. */
export const useClose = () => useContext(CloseContext)!;

const NONE: (PanGesture | NativeGesture)[] = [];

/** What a control in a sheet has to keep its touches from: the system sees to its sheet itself. */
export const useSheetGestures = () => NONE;

export function useSheetList() {
  const gesture = useNativeGesture();
  const top = useSharedValue(0);
  return { gesture, top };
}

export function Sheet({
  title,
  onBack,
  action,
  height,
  onClosed,
  children,
}: {
  title?: string;
  onBack?: () => void;
  action?: ReactNode;
  /** Of a sheet with a list; it can be pulled up. Others are as high as what they hold. */
  height?: number;
  onClosed: () => void;
  children: ReactNode;
}) {
  const theme = useTheme();
  const window = useWindowDimensions();
  const [shown, setShown] = useState(false);
  const stage = useRef<'waiting' | 'open' | 'leaving' | 'gone'>('waiting');
  const list = height !== undefined;

  useEffect(() => {
    let wanted = true;
    whenFree(() => {
      if (!wanted) return;
      stage.current = 'open';
      setShown(true);
    });
    return () => {
      wanted = false;
      if (stage.current === 'leaving') left();
      stage.current = 'waiting';
    };
  }, []);

  const gone = () => {
    if (stage.current === 'gone') return;
    if (stage.current === 'leaving') left();
    stage.current = 'gone';
    onClosed();
  };
  const close = () => {
    if (stage.current === 'waiting') gone();
    if (stage.current !== 'open') return;
    stage.current = 'leaving';
    leaving += 1;
    setShown(false);
  };

  return (
    <Host style={styles.anchor} colorScheme={theme.dark ? 'dark' : 'light'}>
      <BottomSheet isPresented={shown} onIsPresentedChange={(on) => !on && close()} onDismiss={gone} fitToContents={!list}>
        <Group modifiers={[...(list ? [presentationDetents(['medium', 'large'])] : []), presentationDragIndicator('visible'), presentationBackground(theme.elevated)]}>
          <RNHostView matchContents={list ? false : { vertical: true }}>
            <GestureHandlerRootView style={list ? { flex: 1 } : { flex: 0, maxHeight: window.height * 0.85 }}>
              <CloseContext.Provider value={close}>
                {title === undefined ? (
                  <View style={{ height: 24 }} />
                ) : (
                  <View style={styles.head}>
                    <View style={styles.side}>
                      <Actions items={[onBack ? { icon: 'arrow_left', label: t('back') } : { icon: 'close', label: t('close') }]} onPress={onBack ?? close} />
                    </View>
                    <Text numberOfLines={1} style={[styles.title, { color: theme.foreground }]}>
                      {title}
                    </Text>
                    <View style={[styles.side, { alignItems: 'flex-end' }]}>{action}</View>
                  </View>
                )}
                {children}
              </CloseContext.Provider>
            </GestureHandlerRootView>
          </RNHostView>
        </Group>
      </BottomSheet>
    </Host>
  );
}

/** What a sheet holds when it may not fit. */
export function SheetScroll({ children, gap = 16 }: { children: ReactNode; gap?: number }) {
  return (
    <ScrollView keyboardShouldPersistTaps="handled" style={{ flexGrow: 0 }} contentContainerStyle={{ gap, paddingBottom: 20 }}>
      {children}
    </ScrollView>
  );
}

export type Option<T> = { key: T; label: string; detail?: string };

/** Asks for one of several. */
export function choose<T>(title: string, options: Option<T>[], selected: T | undefined, onChoose: (key: T) => void) {
  whenFree(() =>
    ActionSheetIOS.showActionSheetWithOptions(
      {
        title,
        options: [...options.map(({ key, label }) => (key === selected ? `✓ ${label}` : label)), t('cancel')],
        cancelButtonIndex: options.length,
      },
      (at) => {
        const option = options[at];
        if (option) onChoose(option.key);
      },
    ),
  );
}

/** Asks before what cannot be taken back; `action` names it on the button. */
export function confirm({
  title,
  detail,
  action,
  harmless,
  run,
}: {
  title: string;
  detail: string;
  action: string;
  /** Nothing is lost by it, so its button doesn't warn. */
  harmless?: boolean;
  run: () => void;
}) {
  whenFree(() =>
    Alert.alert(title, detail, [
      { text: t('cancel'), style: 'cancel' },
      { text: action, style: harmless ? 'default' : 'destructive', onPress: run },
    ]),
  );
}

/** Asks for a text. */
export function ask({
  title,
  label,
  action,
  initial,
  run,
}: {
  title: string;
  label: string;
  action: string;
  initial?: string;
  /** Of a longer text; Apple's dialog has one line. */
  lines?: number;
  run: (text: string) => void;
}) {
  whenFree(() =>
    Alert.prompt(
      title,
      label,
      [
        { text: t('cancel'), style: 'cancel' },
        { text: action, onPress: (text?: string) => run(text ?? '') },
      ],
      'plain-text',
      initial,
    ),
  );
}

export type MenuItem = { icon: OwnIcon; text: string; destructive?: boolean; run: () => void };

/** The system's menu, opened by an unseen label that lies over `children`. */
export function Menu({
  groups,
  title,
  style,
  children,
}: {
  groups: MenuItem[][];
  title?: string;
  style?: StyleProp<ViewStyle>;
  children: (open: () => void) => ReactNode;
}) {
  const theme = useTheme();
  const pick = (run: () => void) => () => {
    leaving += 1;
    setTimeout(left, MENU_LEAVES);
    run();
  };
  return (
    <View style={style}>
      <View pointerEvents="none">{children(() => {})}</View>
      <Host style={StyleSheet.absoluteFill} colorScheme={theme.dark ? 'dark' : 'light'}>
        <SystemMenu
          label={<Rectangle modifiers={[foregroundStyle('#00000001'), contentShape(shapes.rectangle())]} />}
          modifiers={[accessibilityLabel(title ?? t('more'))]}
        >
          {groups
            .filter((group) => group.length > 0)
            .map((group, at) => (
              <Section key={at} title={at === 0 ? title : undefined}>
                {group.map(({ icon, text, destructive, run }) => (
                  <Button key={text} label={text} systemImage={SYMBOLS[icon]} role={destructive ? 'destructive' : 'default'} onPress={pick(run)} />
                ))}
              </Section>
            ))}
        </SystemMenu>
      </Host>
    </View>
  );
}

const styles = StyleSheet.create({
  anchor: { position: 'absolute', width: 1, height: 1, bottom: 0, left: '50%' },
  head: { flexDirection: 'row', alignItems: 'center', height: 48, marginTop: 18, marginBottom: 12, paddingHorizontal: 16 },
  side: { width: 52 },
  title: { flex: 1, textAlign: 'center', fontSize: 17, fontWeight: '600' },
});
