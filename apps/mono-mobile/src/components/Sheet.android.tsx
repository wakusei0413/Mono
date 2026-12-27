import { useState, type ReactNode } from 'react';
import { StyleSheet, View, type StyleProp, type ViewStyle } from 'react-native';
import { t } from '../i18n';
import { NativeDialog, NativeMenu, NativeOptions } from '../native/material';
import { nav } from '../store/navStore';
import { useTheme } from '../theme';
import { svgOf, type OwnIcon } from './Icon';

export * from './SheetBase';

export type Option<T> = { key: T; label: string; detail?: string };

/** Asks for one of several. */
export function choose<T>(title: string, options: Option<T>[], selected: T | undefined, onChoose: (key: T) => void) {
  nav.present((closed) => <Options title={title} options={options} selected={selected} onChoose={onChoose} closed={closed} />);
}

function Options<T>({
  title,
  options,
  selected,
  onChoose,
  closed,
}: {
  title: string;
  options: Option<T>[];
  selected: T | undefined;
  onChoose: (key: T) => void;
  closed: () => void;
}) {
  const theme = useTheme();
  return (
    <NativeOptions
      pointerEvents="none"
      style={StyleSheet.absoluteFill}
      dark={theme.dark}
      title={title}
      options={options.map(({ label, detail }) => ({ label, detail }))}
      selected={options.findIndex(({ key }) => key === selected)}
      check={svgOf('check')}
      onPick={({ nativeEvent: { at } }) => {
        const option = options[at];
        if (option) onChoose(option.key);
      }}
      onClosed={closed}
    />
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
  nav.present((closed) => <Dialog title={title} detail={detail} action={action} harmless={harmless} run={run} closed={closed} />);
}

/** Asks for a text. */
export function ask({
  title,
  label,
  action,
  initial,
  lines,
  run,
}: {
  title: string;
  label: string;
  action: string;
  initial?: string;
  /** Of a longer text. */
  lines?: number;
  run: (text: string) => void;
}) {
  nav.present((closed) => <Dialog title={title} label={label} action={action} initial={initial} lines={lines} run={run} closed={closed} />);
}

function Dialog({
  run,
  closed,
  initial,
  lines,
  ...rest
}: {
  title: string;
  detail?: string;
  label?: string;
  action: string;
  harmless?: boolean;
  initial?: string;
  lines?: number;
  run: (text: string) => void;
  closed: () => void;
}) {
  const theme = useTheme();
  return (
    <NativeDialog
      pointerEvents="none"
      style={StyleSheet.absoluteFill}
      dark={theme.dark}
      cancel={t('cancel')}
      initial={initial ?? ''}
      lines={lines ?? 1}
      {...rest}
      onAnswer={({ nativeEvent: { text } }) => {
        closed();
        if (text !== null) run(text);
      }}
    />
  );
}

export type MenuItem = { icon: OwnIcon; text: string; destructive?: boolean; run: () => void };

/** A small menu that hangs from what opens it; its groups are set apart by a gap. */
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
  // As they were when it was opened: picking one must not run another that took its place.
  const [shown, setShown] = useState<MenuItem[][] | null>(null);
  return (
    <View style={style}>
      {children(() => setShown(groups.filter((group) => group.length)))}
      {shown && (
        <NativeMenu
          pointerEvents="none"
          style={StyleSheet.absoluteFill}
          dark={theme.dark}
          title={title}
          groups={shown.map((items) => items.map(({ icon, text, destructive }) => ({ icon: svgOf(icon), text, destructive: !!destructive })))}
          onPick={({ nativeEvent: { group, at } }) => {
            shown[group]?.[at]?.run();
          }}
          onClosed={() => setShown(null)}
        />
      )}
    </View>
  );
}
