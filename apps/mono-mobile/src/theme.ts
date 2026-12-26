import { useMemo } from 'react';
import { useColorScheme } from 'react-native';
import { useCore, type Palette } from './core';

export type Theme = Palette & {
  /** The ground that pages lie on. */
  sheet: string;
  /** What floats above it: buttons and titles over the content. */
  raised: string;
};

/** The shadow of what floats. */
export const LIFT = '0 3px 14px rgba(0,0,0,0.13)';

/** Mono's own colors or those of the wallpaper, by day or by night. */
export function useTheme(): Theme {
  const look = useCore('look')!;
  const system = useColorScheme();
  const dark = look.appearance === 'System' ? system !== 'light' : look.appearance === 'Dark';
  const palette = dark ? look.dark : look.light;
  return useMemo(() => ({ ...palette, sheet: dark ? palette.elevated : palette.canvas, raised: dark ? palette.surface : palette.canvas }), [palette, dark]);
}
