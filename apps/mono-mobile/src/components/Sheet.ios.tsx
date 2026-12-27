import type { ReactNode } from 'react';
import { ActionSheetIOS, Alert, View, type StyleProp, type ViewStyle } from 'react-native';
import { t } from '../i18n';
import type { OwnIcon } from './Icon';

export * from './SheetBase';

export type Option<T> = { key: T; label: string; detail?: string };

/** Asks for one of several. */
export function choose<T>(title: string, options: Option<T>[], selected: T | undefined, onChoose: (key: T) => void) {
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
  Alert.alert(title, detail, [
    { text: t('cancel'), style: 'cancel' },
    { text: action, style: harmless ? 'default' : 'destructive', onPress: run },
  ]);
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
  Alert.prompt(
    title,
    label,
    [
      { text: t('cancel'), style: 'cancel' },
      { text: action, onPress: (text?: string) => run(text ?? '') },
    ],
    'plain-text',
    initial,
  );
}

export type MenuItem = { icon: OwnIcon; text: string; destructive?: boolean; run: () => void };

/** A menu of actions; without the icons, which action sheets don't have. */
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
  const open = () => {
    const items = groups.flat();
    ActionSheetIOS.showActionSheetWithOptions(
      {
        title,
        options: [...items.map(({ text }) => text), t('cancel')],
        cancelButtonIndex: items.length,
        destructiveButtonIndex: items.flatMap(({ destructive }, at) => (destructive ? [at] : [])),
      },
      (at) => items[at]?.run(),
    );
  };
  return <View style={style}>{children(open)}</View>;
}
