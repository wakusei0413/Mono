import { requireNativeView } from 'expo';
import type { ColorValue, ViewProps } from 'react-native';

/**
 * Google's own Material 3 Expressive components. They fill the view they get,
 * and those on pages have to be told whether it is night.
 */
export const NativeSeekBar = requireNativeView<
  ViewProps & { active: boolean; motion: boolean; label: string; onDrag: (e: { nativeEvent: { ms: number | null } }) => void }
>('Mono', 'SeekBarView');

export const NativeFaders = requireNativeView<
  ViewProps & { dark: boolean; vertical?: boolean; values: number[]; labels: string[]; onGain: (e: { nativeEvent: { at: number; db: number } }) => void }
>('Mono', 'FadersView');

export const NativeSwitch = requireNativeView<ViewProps & { dark: boolean; on: boolean; /** SVG, as all icons here. */ icon: string }>(
  'Mono',
  'SwitchView',
);

export const NativeConnected = requireNativeView<
  ViewProps & { dark: boolean; choices: { label: string; icon?: string }[]; selected: number; fill?: boolean; onChoose: (e: { nativeEvent: { at: number } }) => void }
>('Mono', 'ConnectedView');

export const NativeButton = requireNativeView<
  ViewProps & { dark: boolean; kind: 'Filled' | 'Tonal' | 'Text'; text: string; icon?: string; usable: boolean; tint?: ColorValue; fill?: ColorValue; onTap: () => void }
>('Mono', 'ButtonView');

export const NativePlayButton = requireNativeView<
  ViewProps & { play: string; pause: string; label: string; iconSize: number; tint: ColorValue; fill: ColorValue }
>('Mono', 'PlayButtonView');

export const NativeActions = requireNativeView<
  ViewProps & { dark: boolean; items: { icon: string; label: string }[]; fill: ColorValue; tint: ColorValue; onTap: (e: { nativeEvent: { at: number } }) => void }
>('Mono', 'ActionsView');

export const NativeSpinner = requireNativeView<ViewProps & { dark: boolean }>('Mono', 'SpinnerView');

export const NativeNavBar = requireNativeView<
  ViewProps & { dark: boolean; tabs: { label: string; icon: string; filled: string }[]; selected: number; onTab: (e: { nativeEvent: { at: number } }) => void }
>('Mono', 'NavBarView');

export const NativeSnackbar = requireNativeView<
  ViewProps & { dark: boolean; text: string; action?: string; onAction: () => void }
>('Mono', 'SnackbarView');

/** These three open a window of their own above everything, which also takes the back gesture. */
export const NativeDialog = requireNativeView<
  ViewProps & {
    dark: boolean;
    title: string;
    detail?: string;
    label?: string;
    initial?: string;
    lines?: number;
    action: string;
    cancel: string;
    harmless?: boolean;
    onAnswer: (e: { nativeEvent: { text: string | null } }) => void;
  }
>('Mono', 'DialogView');

export const NativeOptions = requireNativeView<
  ViewProps & {
    dark: boolean;
    title: string;
    options: { label: string; detail?: string }[];
    selected: number;
    check: string;
    onPick: (e: { nativeEvent: { at: number } }) => void;
    onClosed: () => void;
  }
>('Mono', 'OptionsView');

export const NativeMenu = requireNativeView<
  ViewProps & {
    dark: boolean;
    title?: string;
    groups: { icon: string; text: string; destructive: boolean }[][];
    onPick: (e: { nativeEvent: { group: number; at: number } }) => void;
    onClosed: () => void;
  }
>('Mono', 'MenuView');
