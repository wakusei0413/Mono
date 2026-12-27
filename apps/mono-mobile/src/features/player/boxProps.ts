import type { ReactNode } from 'react';
import type { SharedValue } from 'react-native-reanimated';
import type { PlayerLayout, ViewportSize } from './layout';

/** What the mini player grows into the page with: it cuts off what is outside of it, and what it holds stands still. */
export type BoxProps = { open: SharedValue<number>; size: ViewportSize; layout: PlayerLayout; children: ReactNode };
