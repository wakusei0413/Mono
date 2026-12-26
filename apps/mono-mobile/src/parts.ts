import { requireNativeView } from 'expo';
import type { ViewProps } from 'react-native';
import { current, native } from './core';

type Common = ViewProps & { /** Animations stop while it is out of sight. */ active: boolean };

/** Size of the crystal above the songs of a page. */
export const PAGE_CRYSTAL = 214;
/** A finger is on the way to the page with this cover. */
export const prepare = (url: string | null | undefined, round = false) => {
  if (url) native.prepare?.(url, round, current('settings')?.visualEffects === false ? null : PAGE_CRYSTAL);
};

/** The parts that stay native: drawn by the Rust core inside Compose views. */
export const Crystal = requireNativeView<Common & { url: string | null; playing?: boolean; page?: boolean; /** Faces the viewer. */ upright?: boolean; /** How much of its angle it shows. */ turn?: number; round?: boolean; heart?: boolean; onReady?: () => void }>('Mono', 'CrystalView');
export const Backdrop = requireNativeView<Common & { url: string | null; /** A picture that never moves. */ still?: boolean }>('Mono', 'BackdropView');
export const Lyrics = requireNativeView<Common>('Mono', 'LyricsView');
