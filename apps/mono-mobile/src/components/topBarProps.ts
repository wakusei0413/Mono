import type { ReactNode } from 'react';
import type { SharedValue } from 'react-native-reanimated';
import type { OwnIcon } from './Icon';
import type { MenuItem } from './Sheet';

/** A button of the bar, or one that opens a menu. */
export type BarItem = { icon: OwnIcon; label: string; onPress?: () => void; menu?: { title?: string; groups: MenuItem[][] } };

/** Where the title rests that is not in the middle of its page. */
export type TitlePlace = { left: number; size: number; line: number };

/** A field that filters what the page shows; with `onSubmit` it is what the page is there for. */
export type BarSearch = { value: string; hint: string; onOpen: () => void; onChange: (text: string) => void; onClose: () => void; onSubmit?: (text: string) => void };

export type TopBarProps = {
  title: string;
  /** A tab's own screen has nowhere to go back to. */
  back?: boolean;
  onBack?: () => void;
  /** How far the page is scrolled. */
  y?: SharedValue<number>;
  large?: boolean;
  /** Before the large title, and it goes along. */
  leading?: ReactNode;
  under?: number;
  place?: TitlePlace;
  /** What stays free beside the page. */
  margin?: number;
  /** Of the text of an `under` title, as the page measured it. */
  width?: number;
  items?: BarItem[];
  search?: BarSearch;
  /** Instead of `items`, where the bar is not the system's. */
  children?: ReactNode;
};
