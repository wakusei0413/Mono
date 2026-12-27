import { createContext, useContext, useMemo, type ReactNode } from 'react';
import { useColorScheme } from 'react-native';
import { useCoreStore } from '../store/coreStore';
import type { Palette } from '../types/core';

export type Theme = Palette & {
  /** The ground that pages lie on. */
  sheet: string;
  /** What floats above it: buttons and titles over the content. */
  raised: string;
  /** Precomputed ripple config so recycled list rows reuse one stable object. */
  ripple: { color: string };
  rippleBorderless: { color: string; borderless: true; radius: number };
  vipBg: string;
  playingBg: string;
  hairline: string;
};

/** The shadow of what floats. */
export const LIFT = '0 3px 14px rgba(0,0,0,0.13)';

const ThemeContext = createContext<Theme | null>(null);

/** Computes the active theme once at the app root instead of per list row. `night`: for what lies on something dark by day as well. */
export function ThemeProvider({ night = false, children }: { night?: boolean; children: ReactNode }) {
  const look = useCoreStore((s) => s.look);
  const system = useColorScheme();
  const dark = night || (look.appearance === 'System' ? system !== 'light' : look.appearance === 'Dark');
  const palette = dark ? look.dark : look.light;
  const theme = useMemo<Theme>(() => {
    const rippleColor = `${palette.foreground}1f`;
    return {
      ...palette,
      sheet: dark ? palette.elevated : palette.canvas,
      raised: dark ? palette.surface : palette.canvas,
      ripple: { color: rippleColor },
      rippleBorderless: { color: rippleColor, borderless: true, radius: 22 },
      vipBg: `${palette.accent}29`,
      playingBg: `${palette.accent}14`,
      hairline: `${palette.foreground}14`,
      // On a picture of any color only white can be read.
      ...(night && { muted: '#ffffffa8', accent: '#ffffff', playingBg: '#ffffff24' }),
    };
  }, [palette, dark, night]);

  return <ThemeContext.Provider value={theme}>{children}</ThemeContext.Provider>;
}

/** Mono's own colors or those of the wallpaper, by day or by night. */
export function useTheme(): Theme {
  const theme = useContext(ThemeContext);
  if (!theme) throw new Error('useTheme must be used inside ThemeProvider');
  return theme;
}
