import { Platform } from 'react-native';
import type { PanGesture } from 'react-native-gesture-handler';
import type { AnimatedStyle, SharedValue } from 'react-native-reanimated';
import { create } from 'zustand';
import type { Dock } from './layout';

/** On iOS the mini player is the accessory of the system's tab bar, which decides where it stands. */
export const DOCKED = Platform.OS === 'ios';

/** What the player hands to its small self, which lives in another part of the tree there. */
export type Handle = {
  gesture: PanGesture;
  open: SharedValue<number>;
  shift: SharedValue<number>;
  buttons: AnimatedStyle<{ opacity: number }>;
  pressable: boolean;
  visible: boolean;
  onOpen: () => void;
};

export const useDock = create<{ place: Dock | null; handle: Handle | null }>()(() => ({ place: null, handle: null }));
